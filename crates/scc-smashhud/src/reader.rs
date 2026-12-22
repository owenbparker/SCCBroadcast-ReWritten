//! Port of apps/smashhud/smashhud/reader.py: the stock reader: watches the
//! game's picture ([`crate::capture`]), counts each crew's stock icons
//! ([`crate::stocks`]) and turns that into the crews' score
//! ([`crate::crews`]). Runs while "Read the game" is on.

use crate::capture::Source;
use crate::crews::{CrewTracker, Event};
use crate::stocks::StockRow;
use parking_lot::Mutex;
use scc_capture::RgbImage;
use scc_core::log::Log;
use scc_core::pyjson::truthy;
use scc_core::store::JsonStore;
use scc_core::util::get;
use scc_shared::enginelink::Event as Flag;
use serde_json::{json, Value};
use std::sync::Arc;
use std::thread::JoinHandle;

/// frames a second it reads
pub const EVERY: f64 = 1.0 / 6.0;

/// What's done with the events (an error: Python's exception, as `repr(e)`).
pub type OnEvents = Box<dyn Fn(Vec<Event>) -> Result<(), String> + Send + Sync>;

struct Game {
    tracker: CrewTracker,
    rows: [StockRow; 2],
}

/// `StockReader(config, on_events)`.
pub struct StockReader {
    config: Arc<JsonStore>,
    on_events: OnEvents,
    log: Arc<Log>,
    /// `self._lock`: the game being read (tracker and rows) ...
    game: Mutex<Game>,
    /// ... and the source.
    source: Mutex<Option<Arc<Source>>>,
    pub error: Mutex<Option<String>>,
    /// the last picture (for drawing the boxes), and when
    frame: Mutex<(Option<Arc<RgbImage>>, f64)>,
    pub counts: Mutex<[Option<i64>; 2]>,
    thread: Mutex<Option<JoinHandle<()>>>,
    stop: Arc<Flag>,
}

/// `int(x or 3)` of a per_game setting.
fn per_game_of(cfg: &Value) -> i64 {
    let v = get(get(cfg, "crews"), "per_game");
    if !truthy(v) {
        return 3;
    }
    crate::py::to_int(v).unwrap_or(3)
}

/// `[x0, y0, x1, y1]` of a box setting (None: no box), or the error Python's
/// `strip()` meets.
pub fn box_of(v: &Value) -> Result<Option<[f64; 4]>, String> {
    if !truthy(v) {
        return Ok(None);
    }
    let items: Vec<Value> = match v {
        Value::Array(a) => a.clone(),
        Value::Object(o) => o.keys().map(|k| json!(k)).collect(),
        Value::String(s) => s.chars().map(|c| json!(c.to_string())).collect(),
        other => return Err(format!("TypeError(\"'{}' object is not iterable\")", crate::py::type_name(other))),
    };
    if items.len() < 4 {
        return Err(format!("ValueError('not enough values to unpack (expected 4, got {})')", items.len()));
    }
    let mut out = [0f64; 4];
    for (o, x) in out.iter_mut().zip(&items) {
        *o = match x {
            Value::Number(n) => n.as_f64().unwrap_or(0.0),
            Value::Bool(b) => *b as i64 as f64,
            other => return Err(format!("TypeError(\"type {} doesn't define __round__ method\")", crate::py::type_name(other))),
        };
    }
    Ok(Some(out))
}

impl StockReader {
    pub fn new(config: Arc<JsonStore>, log: Arc<Log>, on_events: OnEvents) -> Arc<StockReader> {
        let n = per_game_of(&config.get());
        let count = n.max(0) as usize;
        Arc::new(StockReader {
            game: Mutex::new(Game { tracker: CrewTracker::new(n), rows: [StockRow::new(count), StockRow::new(count)] }),
            config,
            on_events,
            log,
            source: Mutex::new(None),
            error: Mutex::new(None),
            frame: Mutex::new((None, 0.0)),
            counts: Mutex::new([None, None]),
            thread: Mutex::new(None),
            stop: Arc::new(Flag::default()),
        })
    }

    // --- on and off ---------------------------------------------------------------

    /// `running`.
    pub fn running(&self) -> bool {
        self.thread.lock().as_ref().is_some_and(|t| !t.is_finished())
    }

    /// `apply()`: starts, stops or re-points the reader as the settings say.
    pub fn apply(self: &Arc<Self>) -> Result<(), crate::py::PyErr> {
        let cfg = self.config.get();
        let reader = crate::py::item(&cfg, "reader")?;
        let spec = crate::py::item(reader, "source")?.clone();
        {
            let mut src = self.source.lock();
            if src.as_ref().is_some_and(|s| s.spec != spec_dict(&spec)) {
                if let Some(s) = src.take() {
                    s.close();
                }
            }
            let crews = crate::py::item(&cfg, "crews")?;
            let pg = crate::py::item(crews, "per_game")?;
            let per_game = if truthy(pg) { crate::py::to_int(pg)? } else { 3 };
            let mut game = self.game.lock();
            if per_game != game.tracker.per_game {
                let count = per_game.max(0) as usize;
                *game = Game { tracker: CrewTracker::new(per_game), rows: [StockRow::new(count), StockRow::new(count)] };
            }
        }
        let on = truthy(crate::py::item(reader, "on")?);
        if on && !self.running() {
            self.stop.clear();
            let me = self.clone();
            *self.thread.lock() = Some(
                std::thread::Builder::new()
                    .name("smash-stocks".into())
                    .spawn(move || scc_core::guard::keep("smash-stocks", |m| me.log.error(m), || me.clone().run()))
                    .expect("thread"),
            );
            self.log.info("Reading the game's stocks");
        } else if !on && self.running() {
            self.stop.set();
            let t = self.thread.lock().take();
            if let Some(t) = t {
                // (`join(2)`)
                let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
                while !t.is_finished() && std::time::Instant::now() < until {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                if !t.is_finished() {
                    *self.thread.lock() = Some(t);
                }
            }
            self.close();
            self.log.info("Stopped reading the game");
        }
        Ok(())
    }

    /// `stop()`.
    pub fn stop(&self) {
        self.stop.set();
        self.close();
    }

    fn close(&self) {
        if let Some(s) = self.source.lock().take() {
            s.close();
        }
    }

    /// `reset()`: forget the game in progress (new crew battle).
    pub fn reset(&self) {
        let mut game = self.game.lock();
        game.tracker.reset();
        for row in game.rows.iter_mut() {
            row.forget();
        }
    }

    // --- reading ------------------------------------------------------------------

    /// `grab()`: one picture from the source (also while the reader's off: for the boxes).
    pub fn grab(&self) -> Option<Arc<RgbImage>> {
        let source = {
            let mut src = self.source.lock();
            if src.is_none() {
                let spec = get(&self.config.key("reader"), "source").clone();
                *src = Some(Arc::new(Source::new(&spec, Some(self.log.clone()))));
            }
            src.clone().unwrap()
        };
        match source.grab() {
            Ok(img) => {
                *self.error.lock() = None;
                let img = Arc::new(img);
                *self.frame.lock() = (Some(img.clone()), scc_core::util::now());
                Some(img)
            }
            Err(e) => {
                *self.error.lock() = Some(e);
                None
            }
        }
    }

    /// `snapshot_jpeg(fresh)`.
    pub fn snapshot_jpeg(&self, fresh: bool) -> Option<Vec<u8>> {
        let last = self.frame.lock().0.clone();
        let image = match last {
            Some(img) if !fresh => img,
            _ => self.grab()?,
        };
        let mut out = Vec::new();
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
        enc.write_image(&image.rgb, image.width as u32, image.height as u32, image::ExtendedColorType::Rgb8).ok()?;
        Some(out)
    }

    /// `read(image, now)`: counts the stocks in one picture and feeds the crews' tracker.
    pub fn read(&self, image: &RgbImage, now: Option<f64>) -> Result<Vec<Event>, String> {
        let boxes = get(&self.config.key("reader"), "boxes").clone();
        let bx = [box_of(get(&boxes, "left"))?, box_of(get(&boxes, "right"))?];
        let (counts, events) = {
            let mut game = self.game.lock();
            let g = &mut *game;
            let counts = [
                g.rows[0].read(image, bx[0].as_ref()).map(|n| n as i64),
                g.rows[1].read(image, bx[1].as_ref()).map(|n| n as i64),
            ];
            let characters = [Some(g.rows[0].character), Some(g.rows[1].character)];
            let t = now.unwrap_or_else(scc_core::util::monotonic);
            (counts, g.tracker.feed(t, counts, characters))
        };
        *self.counts.lock() = counts;
        if !events.is_empty() {
            (self.on_events)(events.clone())?;
        }
        Ok(events)
    }

    fn run(self: Arc<Self>) {
        let mut failed: Option<String> = None;
        while !self.stop.is_set() {
            let started = scc_core::util::monotonic();
            let Some(image) = self.grab() else {
                let err = self.error.lock().clone();
                if err != failed {
                    self.log.warn(format!("Stock reader: {}", err.as_deref().unwrap_or("None")));
                }
                failed = err;
                self.stop.wait(1.0);
                continue;
            };
            if failed.is_some() {
                self.log.info("Stock reader: getting the picture again");
            }
            failed = None;
            let boxes = get(&self.config.key("reader"), "boxes").clone();
            if !(truthy(get(&boxes, "left")) && truthy(get(&boxes, "right"))) {
                *self.error.lock() = Some("draw the boxes around both crews' stocks (Stock reader page)".into());
            } else if let Err(e) = self.read(&image, None) {
                *self.error.lock() = Some(format!("couldn't read the stocks ({})", e));
            }
            self.stop.wait((EVERY - (scc_core::util::monotonic() - started)).max(0.0));
        }
    }

    /// `info()`.
    pub fn info(&self) -> Value {
        let cfg = self.config.get();
        let frame_at = self.frame.lock().1;
        let counts = *self.counts.lock();
        let age = if frame_at != 0.0 { json!(((scc_core::util::now() - frame_at) * 10.0).round() / 10.0) } else { Value::Null };
        json!({"on": get(get(&cfg, "reader"), "on"), "running": self.running(), "error": *self.error.lock(),
               "counts": {"left": counts[0], "right": counts[1]},
               "frame_age": age, "game": self.game.lock().tracker.info(), "opencv": true})
    }
}

/// `dict(spec or {})` as `Source` keeps it.
fn spec_dict(spec: &Value) -> Value {
    if spec.is_object() {
        spec.clone()
    } else {
        json!({})
    }
}

use image::ImageEncoder;
