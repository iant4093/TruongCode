//! Shared streaming reader. Bound the parser as well as the final excerpt.
//! DTDs and processing instructions are not part of a preview.
use quick_xml::{escape::resolve_xml_entity, events::Event, Reader, XmlVersion};
use std::borrow::Cow;

pub(super) struct Element<'a> {
    pub name: &'a str,
    attributes: Vec<(&'a str, Cow<'a, str>)>,
}

impl Element<'_> {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.attributes.iter().find_map(|(key, value)| {
            (*key == name || key.split_once(':').is_some_and(|(_, local)| local == name))
                .then_some(value.as_ref())
        })
    }

    // A p:sldId has both an integer "id" and a relationship "r:id".
    pub fn relationship(&self) -> Option<&str> {
        self.attributes
            .iter()
            .find_map(|(key, value)| key.ends_with(":id").then_some(value.as_ref()))
    }

    pub fn enabled(&self, key: &str) -> bool {
        matches!(self.get(key), Some("1" | "true" | "on"))
    }
}

pub(super) enum Token<'a> {
    Open(Element<'a>),
    Text(&'a str),
    Close(&'a str),
}

fn valid_text(text: &str) -> bool {
    !text.chars().any(|c| matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}'))
}

pub(super) fn walk(
    xml: &str,
    root: &str,
    mut visit: impl FnMut(&[String], Token<'_>) -> Option<()>,
) -> Option<()> {
    let mut reader = Reader::from_str(xml.strip_prefix('\u{feff}').unwrap_or(xml));
    reader.config_mut().expand_empty_elements = true;
    reader.config_mut().check_comments = true;
    let mut parents = Vec::new();
    let mut seen = false;
    for index in 0..400_000 {
        match reader.read_event().ok()? {
            Event::Start(tag) => {
                let name = tag.local_name().into_inner();
                if parents.len() >= 64 || name.is_empty() || tag.name().into_inner().len() > 256 {
                    return None;
                }
                if parents.is_empty() {
                    if seen || name != root {
                        return None;
                    }
                    seen = true;
                }
                let mut attributes = Vec::new();
                for item in tag.attributes() {
                    if attributes.len() >= 128 {
                        return None;
                    }
                    let item = item.ok()?;
                    let key = item.key.into_inner();
                    if key.len() > 256 || item.value.len() > 32_768 {
                        return None;
                    }
                    let value = item.normalized_value(XmlVersion::Implicit1_0).ok()?;
                    if !valid_text(&value) {
                        return None;
                    }
                    attributes.push((key, value));
                }
                visit(&parents, Token::Open(Element { name, attributes }))?;
                parents.push(name.to_owned());
            }
            Event::End(tag) => {
                let name = parents.pop()?;
                if name != tag.local_name().into_inner() {
                    return None;
                }
                visit(&parents, Token::Close(&name))?;
            }
            Event::Text(text) => {
                if !valid_text(&text) {
                    return None;
                }
                if !parents.is_empty() {
                    visit(&parents, Token::Text(&text))?;
                } else if !text.trim().is_empty() {
                    return None;
                }
            }
            Event::CData(text) if !parents.is_empty() && valid_text(&text) => {
                visit(&parents, Token::Text(&text))?;
            }
            Event::GeneralRef(entity) if !parents.is_empty() => {
                let mut utf8 = [0; 4];
                let text = match entity.resolve_char_ref().ok()? {
                    Some(c) => &*c.encode_utf8(&mut utf8),
                    None => resolve_xml_entity(&entity)?,
                };
                if !valid_text(text) {
                    return None;
                }
                visit(&parents, Token::Text(text))?;
            }
            Event::Decl(decl) if index == 0 && decl.version().is_ok() => {}
            Event::Comment(_) => {}
            Event::Eof => return (seen && parents.is_empty()).then_some(()),
            _ => return None,
        }
    }
    None
}
