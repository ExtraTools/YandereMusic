//! Небольшой диалект HTML для нативного StyledText. Разбираем документ один раз
//! при загрузке. В разметку Slint попадают только собственные маркеры и текст.
use roxmltree::{Document, Node, ParsingOptions};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

const MAX_BLOCKS: usize = 24;
const MAX_DEPTH: u8 = 8;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Block {
    pub kind: &'static str,
    pub marker: String,
    /// Текст для доступности и для рендереров без поддержки форматирования.
    pub text: String,
    pub markdown: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(try_from = "String", into = "String")]
pub struct Html {
    source: String,
    pub blocks: Vec<Block>,
}

impl From<Html> for String {
    fn from(value: Html) -> Self {
        value.source
    }
}

type Result<T> = std::result::Result<T, &'static str>;

impl TryFrom<String> for Html {
    type Error = &'static str;

    fn try_from(source: String) -> Result<Self> {
        if source.len() > 8192 || source.contains("<!") || source.contains("<?") {
            return Err("недопустимый размер или декларация HTML");
        }
        let fragment = source
            .replace("<br>", "<br/>")
            .replace("<hr>", "<hr/>")
            .replace("&nbsp;", "&#160;")
            .replace("&mdash;", "—")
            .replace("&ndash;", "–")
            .replace("&laquo;", "«")
            .replace("&raquo;", "»");
        let wrapped = format!("<article>{fragment}</article>");
        let doc = Document::parse_with_options(
            &wrapped,
            ParsingOptions {
                allow_dtd: false,
                nodes_limit: 192,
                ..Default::default()
            },
        )
        .map_err(|_| "проверь закрывающие теги и HTML-сущности")?;
        let mut blocks = Vec::new();
        let mut paragraph = Block::default();
        for n in doc.root_element().children() {
            if n.is_element() {
                let name = n.tag_name().name();
                if matches!(
                    name,
                    "p" | "h1" | "h2" | "h3" | "blockquote" | "ul" | "ol" | "hr"
                ) {
                    finish(&mut blocks, std::mem::take(&mut paragraph))?;
                    element(n)?;
                    match name {
                        "ul" | "ol" => {
                            let mut count = 0;
                            for child in n.children() {
                                if child.is_text() && child.text().unwrap_or("").trim().is_empty() {
                                    continue;
                                }
                                element(child)?;
                                if !child.has_tag_name("li") {
                                    return Err("в списке допустимы только элементы li");
                                }
                                count += 1;
                                let marker = if name == "ul" {
                                    "•".into()
                                } else {
                                    format!("{count}.")
                                };
                                let mut b = Block {
                                    kind: "item",
                                    marker,
                                    ..Default::default()
                                };
                                children(child, &mut b, 0, false)?;
                                finish(&mut blocks, b)?;
                            }
                        }
                        "hr" if !n.has_children() => {
                            finish(
                                &mut blocks,
                                Block {
                                    kind: "rule",
                                    ..Default::default()
                                },
                            )?;
                        }
                        "hr" => return Err("у hr не должно быть содержимого"),
                        _ => {
                            let mut b = Block {
                                kind: match name {
                                    "h1" | "h2" | "h3" => "heading",
                                    "blockquote" => "quote",
                                    _ => "paragraph",
                                },
                                ..Default::default()
                            };
                            children(n, &mut b, 0, false)?;
                            finish(&mut blocks, b)?;
                        }
                    }
                    continue;
                }
            }
            inline(n, &mut paragraph, 0, false)?;
        }
        finish(&mut blocks, paragraph)?;
        if !blocks.iter().any(|b| !b.text.is_empty()) {
            return Err("в HTML нет текста");
        }
        Ok(Self { source, blocks })
    }
}

fn finish(blocks: &mut Vec<Block>, mut b: Block) -> Result<()> {
    b.text.truncate(b.text.trim_end().len());
    if b.text.is_empty() && b.kind != "rule" {
        return Ok(());
    }
    if blocks.len() >= MAX_BLOCKS {
        return Err("слишком много блоков");
    }
    if b.kind.is_empty() {
        b.kind = "paragraph";
    }
    b.markdown.truncate(b.markdown.trim_end().len());
    blocks.push(b);
    Ok(())
}

fn element(n: Node<'_, '_>) -> Result<()> {
    if !n.is_element() || n.tag_name().namespace().is_some() || n.namespaces().next().is_some() {
        return Err("неизвестный HTML-элемент");
    }
    if n.attributes().next().is_some() && !n.has_tag_name("a") {
        return Err("атрибуты запрещены");
    }
    Ok(())
}

fn children(n: Node<'_, '_>, b: &mut Block, depth: u8, link: bool) -> Result<()> {
    for child in n.children() {
        inline(child, b, depth + 1, link)?;
    }
    Ok(())
}

fn inline(n: Node<'_, '_>, b: &mut Block, depth: u8, link: bool) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err("слишком глубокая вложенность HTML");
    }
    if n.is_text() {
        for c in n.text().unwrap_or("").chars() {
            if c.is_ascii_whitespace() {
                if !b.text.is_empty() && !b.text.ends_with([' ', '\n']) {
                    b.text.push(' ');
                    b.markdown.push(' ');
                }
                continue;
            }
            if !super::data::safe_char(c) {
                return Err("недопустимый символ");
            }
            b.text.push(c);
            // Не даём обычному тексту (включая декодированные сущности)
            // становиться ссылками или второй независимой разметкой.
            if c.is_ascii_punctuation() {
                let _ = write!(b.markdown, "&#{};", c as u32);
            } else {
                b.markdown.push(c);
            }
        }
        return Ok(());
    }
    element(n)?;
    let (left, right) = match n.tag_name().name() {
        "br" if !n.has_children() => {
            b.text.push('\n');
            b.markdown.push_str("  \n");
            return Ok(());
        }
        "b" | "strong" => ("**", "**"),
        "i" | "em" => ("*", "*"),
        "s" | "del" => ("~~", "~~"),
        "u" => ("<u>", "</u>"),
        "a" if !link && n.attributes().len() == 1 => match n.attribute("href") {
            Some("#updates") => ("[", "](#updates)"),
            Some("#history") => ("[", "](#history)"),
            _ => return Err("ссылка должна вести на #updates или #history"),
        },
        _ => return Err("недопустимый тег или вложение в тексте"),
    };
    b.markdown.push_str(left);
    children(n, b, depth, link || left == "[")?;
    b.markdown.push_str(right);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn russian_text_lists_links_and_entities() {
        let doc = Html::try_from(
            r##"<h2>Что нового</h2><p>До &amp; после<br>Слушай <b>на ПК</b> и <em>в пути</em>.</p>
           <ol><li>Первый</li><li>Второй</li></ol><ul><li>Ещё</li></ul>
           <hr><blockquote>См. <a href="#history">историю</a>.</blockquote>"##
                .to_owned(),
        )
        .unwrap();
        let b = doc.blocks;
        assert_eq!(b.len(), 7);
        assert_eq!(b[0].kind, "heading");
        assert_eq!(b[1].text, "До & после\nСлушай на ПК и в пути.");
        assert!(b[1].markdown.contains("**на ПК**"));
        assert_eq!(b[3].marker, "2.");
        assert_eq!(b[4].marker, "•");
        assert_eq!(b[5].kind, "rule");
        assert!(b[6].markdown.contains("[историю](#history)"));
    }

    #[test]
    fn no_external_sources_or_active_content() {
        for s in [
            "<p>нет",
            "<b onclick='evil'>X</b>",
            "<a href='javascript:alert()'>X</a>",
            "<img src='http://elsewhere/'/>",
            "<a href='https://example.com'>ссылка</a>",
            "<p xmlns='x'>текст</p>",
            "<iframe/>",
            "<script>test</script>",
            "<a href='#updates'><a href='#history'>X</a></a>",
            "<p>&#x202e;</p>",
            "<style>foo</style>",
            "<!DOCTYPE a><p>A</p>",
            "<p> </p>",
            "<ul><i>x</i></ul>",
            "<li>x</li>",
            "<hr>",
        ] {
            assert!(Html::try_from(s.to_owned()).is_err(), "{s}");
        }
        for s in [
            "<p>абв</p>".repeat(25),
            "x".repeat(8193),
            format!("{}abc{}", "<i>".repeat(10), "</i>".repeat(10)),
        ] {
            assert!(Html::try_from(s).is_err());
        }
    }

    #[test]
    fn opaque_text_cannot_turn_into_markup() {
        let sample = Html::try_from("[X](#history) &lt;u&gt;xx&lt;/u&gt;".to_owned()).unwrap();
        let block = &sample.blocks[0];
        assert!(!block.markdown.contains('[') && !block.markdown.contains('<'));
        assert_eq!(block.text, "[X](#history) <u>xx</u>");
    }
}
