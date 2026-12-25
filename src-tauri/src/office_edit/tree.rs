//! Element tree with byte ranges, for edits that depend on document structure.
//! Changes are splices into the original text, so untouched markup stays as-is.

use super::xmlscan::{attr_local_value, next_tag, unescape_text};

#[derive(Debug)]
pub(crate) struct Element {
    pub qname: String,
    pub local: String,
    /// `<` of the start tag.
    pub start: usize,
    /// Just after `>` of the start tag.
    pub open_end: usize,
    /// `<` of the end tag. Equals `open_end` for a self-closing element.
    pub close_start: usize,
    pub end: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub self_closing: bool,
}

pub(crate) struct Tree<'a> {
    pub xml: &'a str,
    pub nodes: Vec<Element>,
}

impl<'a> Tree<'a> {
    pub fn parse(xml: &'a str) -> Self {
        let mut nodes: Vec<Element> = Vec::new();
        let mut stack: Vec<usize> = Vec::new();
        let mut pos = 0usize;
        while let Some(tag) = next_tag(xml, pos) {
            pos = tag.end;
            if tag.qname.starts_with('!') {
                continue;
            }
            if tag.is_end {
                if let Some(at) = stack
                    .iter()
                    .rposition(|&index| nodes[index].qname == tag.qname)
                {
                    let index = stack[at];
                    nodes[index].close_start = tag.start;
                    nodes[index].end = tag.end;
                    stack.truncate(at);
                }
                continue;
            }
            let parent = stack.last().copied();
            let index = nodes.len();
            nodes.push(Element {
                qname: tag.qname,
                local: tag.local,
                start: tag.start,
                open_end: tag.end,
                close_start: if tag.is_self { tag.end } else { xml.len() },
                end: if tag.is_self { tag.end } else { xml.len() },
                parent,
                children: Vec::new(),
                self_closing: tag.is_self,
            });
            if let Some(parent) = parent {
                nodes[parent].children.push(index);
            }
            if !tag.is_self {
                stack.push(index);
            }
        }
        Self { xml, nodes }
    }

    pub fn node(&self, index: usize) -> &Element {
        &self.nodes[index]
    }

    pub fn local(&self, index: usize) -> &str {
        &self.nodes[index].local
    }

    pub fn children(&self, index: usize) -> &[usize] {
        &self.nodes[index].children
    }

    pub fn child(&self, index: usize, local: &str) -> Option<usize> {
        self.children(index)
            .iter()
            .copied()
            .find(|&child| self.local(child) == local)
    }

    /// Every element inside `index`, in document order.
    pub fn descendants(&self, index: usize) -> impl Iterator<Item = usize> + '_ {
        let end = self.nodes[index].end;
        (index + 1..self.nodes.len()).take_while(move |&next| self.nodes[next].start < end)
    }

    pub fn has_descendant(&self, index: usize, locals: &[&str]) -> bool {
        self.descendants(index)
            .any(|item| locals.contains(&self.local(item)))
    }

    /// The first element with this local name, anywhere in the part.
    pub fn first(&self, local: &str) -> Option<usize> {
        (0..self.nodes.len()).find(|&index| self.local(index) == local)
    }

    pub fn attr(&self, index: usize, local: &str) -> Option<String> {
        attr_local_value(self.open_tag(index), local)
    }

    pub fn open_tag(&self, index: usize) -> &'a str {
        let node = &self.nodes[index];
        &self.xml[node.start..node.open_end]
    }

    pub fn outer(&self, index: usize) -> &'a str {
        let node = &self.nodes[index];
        &self.xml[node.start..node.end]
    }

    pub fn inner(&self, index: usize) -> &'a str {
        let node = &self.nodes[index];
        &self.xml[node.open_end..node.close_start]
    }

    /// Decoded character data of a leaf such as `w:t`, `v`, or `f`.
    pub fn text(&self, index: usize) -> String {
        let raw = self.inner(index);
        if let Some(cdata) = raw
            .trim()
            .strip_prefix("<![CDATA[")
            .and_then(|rest| rest.strip_suffix("]]>"))
        {
            return cdata.to_string();
        }
        unescape_text(raw)
    }
}

/// One replacement of `start..end`. An empty range inserts.
pub(crate) struct Splice {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Apply non-overlapping splices. Insertions at one point keep their given order.
pub(crate) fn splice(xml: &str, mut splices: Vec<Splice>) -> String {
    splices.sort_by_key(|item| (item.start, item.end));
    let mut out = String::with_capacity(xml.len());
    let mut at = 0usize;
    for item in splices {
        if item.start < at {
            continue;
        }
        out.push_str(&xml[at..item.start]);
        out.push_str(&item.text);
        at = item.end;
    }
    out.push_str(&xml[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_cover_prefixed_and_self_closing_elements() {
        let xml = r#"<?xml version="1.0"?><w:a x="1"><w:b/><w:c>t &amp; u</w:c></w:a>"#;
        let tree = Tree::parse(xml);
        let a = tree.first("a").unwrap();
        assert_eq!(tree.outer(a), &xml[xml.find("<w:a").unwrap()..]);
        assert_eq!(tree.attr(a, "x").as_deref(), Some("1"));
        let c = tree.child(a, "c").unwrap();
        assert_eq!(tree.text(c), "t & u");
        assert!(tree.node(tree.child(a, "b").unwrap()).self_closing);
        assert_eq!(tree.descendants(a).count(), 2);
    }

    #[test]
    fn splices_apply_in_position_order() {
        let out = splice(
            "abcdef",
            vec![
                Splice {
                    start: 4,
                    end: 5,
                    text: "E".into(),
                },
                Splice {
                    start: 2,
                    end: 2,
                    text: "+".into(),
                },
                Splice {
                    start: 2,
                    end: 2,
                    text: "-".into(),
                },
            ],
        );
        assert_eq!(out, "ab+-cdEf");
    }
}
