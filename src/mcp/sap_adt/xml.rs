//! Small helpers for the XML that ADT speaks.
//!
//! ADT answers with namespaced XML whose prefixes differ between releases
//! (`adtcore:name`, `name`, ...). The helpers therefore match elements and
//! attributes by their *local* name and ignore the namespace, which is what
//! the TypeScript client (`removeNSPrefix`) does as well.

use roxmltree::{Document, Node};

/// Parses `text`; the error names what was being read.
pub fn parse<'a>(text: &'a str, what: &str) -> anyhow::Result<Document<'a>> {
    Document::parse(text).map_err(|error| anyhow::anyhow!("invalid XML in {what}: {error}"))
}

/// Value of the attribute with the local name `name`.
pub fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes()
        .find(|attribute| attribute.name() == name)
        .map(|attribute| attribute.value())
}

/// Like [`attr`], but an empty string when the attribute is missing.
pub fn attr_or_empty<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    attr(node, name).unwrap_or_default()
}

/// Element descendants (including `node` itself) with the local name `name`.
pub fn descendants<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.descendants()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

/// Direct element children with the local name `name`.
pub fn children<'a, 'input>(
    node: Node<'a, 'input>,
    name: &'static str,
) -> impl Iterator<Item = Node<'a, 'input>> {
    node.children()
        .filter(move |child| child.is_element() && child.tag_name().name() == name)
}

/// First direct element child with the local name `name`.
pub fn child<'a, 'input>(node: Node<'a, 'input>, name: &'static str) -> Option<Node<'a, 'input>> {
    children(node, name).next()
}

/// All text below `node`, concatenated and trimmed.
pub fn text(node: Node<'_, '_>) -> String {
    node.descendants()
        .filter(Node::is_text)
        .filter_map(|text| text.text())
        .collect::<String>()
        .trim()
        .to_string()
}

/// Text of the first direct child named `name`, or an empty string.
pub fn child_text(node: Node<'_, '_>, name: &'static str) -> String {
    child(node, name).map(text).unwrap_or_default()
}

/// Escapes `text` for use in XML text and attribute values.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            c => escaped.push(c),
        }
    }
    escaped
}

/// Renders an XML document as an indented outline: one line per element with
/// its local name, attributes and text. Used for responses whose structure
/// varies too much between releases to map them field by field; the model
/// reads the outline well and it is much shorter than the XML.
pub fn outline(document: &Document<'_>) -> String {
    let mut lines = Vec::new();
    outline_node(document.root_element(), 0, &mut lines);
    lines.join("\n")
}

fn outline_node(node: Node<'_, '_>, depth: usize, lines: &mut Vec<String>) {
    let name = node.tag_name().name();
    // Atom links are navigation for IDEs and only add noise.
    if name == "link" && depth > 0 {
        return;
    }
    let mut line = format!("{}{name}", "  ".repeat(depth));
    for attribute in node.attributes() {
        if attribute.value().is_empty() {
            continue;
        }
        line.push_str(&format!(" {}={:?}", attribute.name(), attribute.value()));
    }
    let elements: Vec<_> = node.children().filter(Node::is_element).collect();
    if elements.is_empty() {
        let value = text(node);
        if !value.is_empty() {
            line.push_str(": ");
            line.push_str(&value);
        }
    }
    lines.push(line);
    for element in elements {
        outline_node(element, depth + 1, lines);
    }
}

/// The message of an ADT error response (`<exc:exception>`), if `body` is one.
pub fn exception_message(body: &str) -> Option<String> {
    let document = Document::parse(body).ok()?;
    let root = document.root_element();
    if root.tag_name().name() != "exception" {
        return None;
    }
    let message = [
        child_text(root, "localizedMessage"),
        child_text(root, "message"),
    ]
    .into_iter()
    .find(|text| !text.is_empty())?;
    let kind = child(root, "type").and_then(|node| attr(node, "id"));
    Some(match kind {
        Some(kind) if !kind.is_empty() => format!("{message} ({kind})"),
        _ => message,
    })
}

/// Turns an HTML page (dump summaries) into plain text: tags removed,
/// block elements on their own lines, common entities decoded.
pub fn html_to_text(html: &str) -> String {
    let block = regex::Regex::new(r"(?i)<\s*(br|/p|/div|/tr|/h\d|/li|/table|/pre)\b[^>]*>")
        .expect("valid regex");
    let cell = regex::Regex::new(r"(?i)<\s*/t[dh]\s*>").expect("valid regex");
    let tags = regex::Regex::new(r"(?s)<[^>]*>").expect("valid regex");
    let scripts =
        regex::Regex::new(r"(?is)<(script|style)\b.*?</(script|style)\s*>").expect("valid regex");
    let text = scripts.replace_all(html, "");
    let text = block.replace_all(&text, "\n");
    let text = cell.replace_all(&text, " | ");
    let text = tags.replace_all(&text, "");
    let text = decode_entities(&text);
    let mut lines = Vec::new();
    let mut blank = false;
    for line in text.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !blank && !lines.is_empty() {
                lines.push(String::new());
            }
            blank = true;
        } else {
            lines.push(line.to_string());
            blank = false;
        }
    }
    lines.join("\n").trim().to_string()
}

fn decode_entities(text: &str) -> String {
    let entity = regex::Regex::new(r"&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);").expect("valid regex");
    entity
        .replace_all(text, |captures: &regex::Captures<'_>| {
            let name = &captures[1];
            let decoded = if let Some(hex) = name.strip_prefix("#x") {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(decimal) = name.strip_prefix('#') {
                decimal.parse().ok().and_then(char::from_u32)
            } else {
                match name {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                }
            };
            decoded
                .map(String::from)
                .unwrap_or_else(|| captures[0].to_string())
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_elements_and_attributes_by_local_name() {
        let body = r#"<adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">
            <adtcore:objectReference adtcore:name="ZTEST" adtcore:type="PROG/P"/>
        </adtcore:objectReferences>"#;
        let document = parse(body, "test").unwrap();
        let reference = descendants(document.root_element(), "objectReference")
            .next()
            .unwrap();
        assert_eq!(attr(reference, "name"), Some("ZTEST"));
        assert_eq!(attr_or_empty(reference, "missing"), "");
    }

    #[test]
    fn outlines_documents_without_links() {
        let body = r#"<a:root xmlns:a="urn:a" x="1"><a:item name="one">text</a:item><a:link href="h"/></a:root>"#;
        let document = parse(body, "test").unwrap();
        assert_eq!(
            outline(&document),
            "root x=\"1\"\n  item name=\"one\": text"
        );
    }

    #[test]
    fn reads_adt_exceptions() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><exc:exception xmlns:exc="http://www.sap.com/abapxml/types/communicationframework"><namespace id="com.sap.adt"/><type id="ExceptionResourceNotFound"/><message lang="EN">Resource not found</message><localizedMessage lang="EN">Object ZX does not exist</localizedMessage></exc:exception>"#;
        assert_eq!(
            exception_message(body).as_deref(),
            Some("Object ZX does not exist (ExceptionResourceNotFound)")
        );
        assert_eq!(exception_message("<other/>"), None);
        assert_eq!(exception_message("not xml"), None);
    }

    #[test]
    fn escapes_and_converts_html() {
        assert_eq!(escape("a<b & \"c\""), "a&lt;b &amp; &quot;c&quot;");
        let html = "<html><style>x{}</style><h2>Error</h2><p>COMPUTE_INT_ZERODIVIDE&nbsp;&amp;<br>line</p><table><tr><td>a</td><td>b</td></tr></table></html>";
        assert_eq!(
            html_to_text(html),
            "Error\nCOMPUTE_INT_ZERODIVIDE &\nline\na | b |"
        );
    }
}
