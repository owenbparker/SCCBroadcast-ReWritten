//! The bits of Python's `xml.etree.ElementTree` the importers use, over
//! roxmltree: `tag`, `get`, children, `find` (simple paths and `.//tag`),
//! `iter(tag)`.

use roxmltree::Node;

/// ElementTree's tag: `name`, or `{namespace}name`.
pub fn tag(n: Node) -> String {
    let t = n.tag_name();
    match t.namespace() {
        Some(ns) => format!("{{{}}}{}", ns, t.name()),
        None => t.name().to_string(),
    }
}

/// `el.get(attr)` (attributes without a namespace).
pub fn get<'a>(n: Node<'a, '_>, attr: &str) -> Option<&'a str> {
    n.attribute(attr)
}

/// `list(el)`: the child elements.
pub fn children<'a, 'i>(n: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(|c| c.is_element())
}

/// `el.find(path)`: "a/b/c" (child steps) or ".//tag" (any descendant).
pub fn find<'a, 'i>(n: Node<'a, 'i>, path: &str) -> Option<Node<'a, 'i>> {
    if let Some(t) = path.strip_prefix(".//") {
        return n.descendants().skip(1).find(|d| d.is_element() && tag(*d) == t);
    }
    let mut cur = n;
    for step in path.split('/') {
        cur = children(cur).find(|c| tag(*c) == step)?;
    }
    Some(cur)
}

/// `el.iter(tag)` (the element itself first, then its descendants, in
/// document order); `None` = every element.
pub fn iter<'a, 'i>(n: Node<'a, 'i>, t: Option<&'a str>) -> impl Iterator<Item = Node<'a, 'i>> + 'a
where
    'i: 'a,
{
    n.descendants().filter(move |d| d.is_element() && t.map(|t| tag(*d) == t).unwrap_or(true))
}

/// roxmltree's options for files written by other programs (DTDs allowed).
pub fn opts() -> roxmltree::ParsingOptions {
    roxmltree::ParsingOptions { allow_dtd: true, ..Default::default() }
}
