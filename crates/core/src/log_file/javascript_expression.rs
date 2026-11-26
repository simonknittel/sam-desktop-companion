//! The translation of the JavaScript expressions of the shared patterns into
//! the syntax of `fancy-regex`, with the semantics of JavaScript (without the
//! flags `i`, `s`, `u` and `v`):
//!
//! - `\d` and `\w` match only ASCII characters, also in a class.
//! - `.` matches each character except a line terminator of JavaScript (`\n`,
//!   `\r`, U+2028 and U+2029).
//! - `\<` and `\>` are the characters `<` and `>`. In `fancy-regex`, they are
//!   word boundaries.
//! - With the flag `m`, `^` and `$` match at each line terminator of
//!   JavaScript. Without it, they match only at the start and at the end of
//!   the text.
//!
//! The translation refuses each construct that it does not know, thus a new
//! pattern cannot get a different meaning without an error.

use std::iter::Peekable;
use std::str::CharIndices;

const LINE_START: &str = r"(?:\A|(?<=[\n\r\x{2028}\x{2029}]))";
const LINE_END: &str = r"(?=[\n\r\x{2028}\x{2029}]|\z)";
const TEXT_START: &str = r"\A";
const TEXT_END: &str = r"\z";
const ANY_CHARACTER_EXCEPT_LINE_TERMINATOR: &str = r"[^\n\r\x{2028}\x{2029}]";
const DIGIT_RANGES: &str = "0-9";
const WORD_CHARACTER_RANGES: &str = "0-9A-Za-z_";

/// The meaning of `^` and `$`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineAnchors {
    /// The flag `m`: at each line terminator
    Multiline,
    /// No flag `m`: only at the start and at the end of the text
    WholeText,
}

#[derive(Debug, thiserror::Error)]
#[error("unsupported construct {construct:?} at character {position}")]
pub struct TranslationError {
    construct: String,
    position: usize,
}

impl TranslationError {
    fn new(construct: impl Into<String>, position: usize) -> Self {
        Self {
            construct: construct.into(),
            position,
        }
    }
}

type Characters<'source> = Peekable<CharIndices<'source>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClassItem {
    Start,
    ClassEscape,
    Dash,
    Other,
}

pub(crate) fn translate(
    source: &str,
    line_anchors: LineAnchors,
) -> Result<String, TranslationError> {
    let mut translation = String::with_capacity(source.len() * 2);
    let mut characters = source.char_indices().peekable();

    while let Some((position, character)) = characters.next() {
        match character {
            '\\' => match next_escaped_character(&mut characters, position)? {
                'd' => push_class(&mut translation, DIGIT_RANGES),
                'w' => push_class(&mut translation, WORD_CHARACTER_RANGES),
                escaped => push_common_escape(&mut translation, escaped, position)?,
            },
            '.' => translation.push_str(ANY_CHARACTER_EXCEPT_LINE_TERMINATOR),
            '^' => translation.push_str(match line_anchors {
                LineAnchors::Multiline => LINE_START,
                LineAnchors::WholeText => TEXT_START,
            }),
            '$' => translation.push_str(match line_anchors {
                LineAnchors::Multiline => LINE_END,
                LineAnchors::WholeText => TEXT_END,
            }),
            '[' => translate_class(&mut characters, position, &mut translation)?,
            '(' => translate_group_start(&mut characters, &mut translation)?,
            '{' => translate_quantifier(&mut characters, position, &mut translation)?,
            // JavaScript reads them as characters here, `fancy-regex` possibly not
            ']' | '}' => return Err(TranslationError::new(character, position)),
            _ => translation.push(character),
        }
    }

    Ok(translation)
}

fn push_class(translation: &mut String, ranges: &str) {
    translation.push('[');
    translation.push_str(ranges);
    translation.push(']');
}

fn next_escaped_character(
    characters: &mut Characters,
    position: usize,
) -> Result<char, TranslationError> {
    characters
        .next()
        .map(|(_, escaped)| escaped)
        .ok_or_else(|| TranslationError::new("\\", position))
}

/// The escapes with the same meaning in a class and outside of a class
fn push_common_escape(
    translation: &mut String,
    escaped: char,
    position: usize,
) -> Result<(), TranslationError> {
    match escaped {
        'n' => translation.push_str(r"\n"),
        'r' => translation.push_str(r"\r"),
        't' => translation.push_str(r"\t"),
        '<' | '>' => translation.push(escaped),
        _ if escaped.is_ascii_punctuation() => {
            translation.push('\\');
            translation.push(escaped);
        }
        _ => return Err(TranslationError::new(format!("\\{escaped}"), position)),
    }
    Ok(())
}

fn translate_class(
    characters: &mut Characters,
    start_position: usize,
    translation: &mut String,
) -> Result<(), TranslationError> {
    translation.push('[');
    if characters
        .next_if(|&(_, character)| character == '^')
        .is_some()
    {
        translation.push('^');
    }
    // JavaScript: `[]` matches no character and `[^]` matches each character.
    // `fancy-regex`: a `]` at this position is a character of the class.
    if let Some(&(position, ']')) = characters.peek() {
        return Err(TranslationError::new("[]", position));
    }

    let mut previous_item = ClassItem::Start;
    loop {
        let Some((position, character)) = characters.next() else {
            return Err(TranslationError::new("[", start_position));
        };

        previous_item = match character {
            ']' => {
                translation.push(']');
                return Ok(());
            }
            '\\' => match next_escaped_character(characters, position)? {
                escaped @ ('d' | 'w') => {
                    // JavaScript makes a range with a class escape a set of characters
                    if previous_item == ClassItem::Dash {
                        return Err(TranslationError::new(format!("-\\{escaped}"), position));
                    }
                    translation.push_str(if escaped == 'd' {
                        DIGIT_RANGES
                    } else {
                        WORD_CHARACTER_RANGES
                    });
                    ClassItem::ClassEscape
                }
                escaped => {
                    push_common_escape(translation, escaped, position)?;
                    ClassItem::Other
                }
            },
            '-' => {
                let is_class_end = matches!(characters.peek(), Some(&(_, ']')));
                // See above. `--` is a set operation in `fancy-regex`.
                if (previous_item == ClassItem::ClassEscape && !is_class_end)
                    || previous_item == ClassItem::Dash
                {
                    return Err(TranslationError::new("-", position));
                }
                translation.push('-');
                ClassItem::Dash
            }
            // A nested class and the set operations `&&` and `~~` in `fancy-regex`
            '[' | '&' | '~' => {
                translation.push('\\');
                translation.push(character);
                ClassItem::Other
            }
            _ => {
                translation.push(character);
                ClassItem::Other
            }
        };
    }
}

fn translate_group_start(
    characters: &mut Characters,
    translation: &mut String,
) -> Result<(), TranslationError> {
    translation.push('(');
    let Some((question_mark_position, _)) = characters.next_if(|&(_, character)| character == '?')
    else {
        return Ok(());
    };
    translation.push('?');

    match characters.next() {
        Some((_, kind @ (':' | '=' | '!'))) => translation.push(kind),
        Some((name_position, '<')) => {
            let mut name = String::new();
            loop {
                match characters.next() {
                    Some((_, '>')) if !name.is_empty() => break,
                    Some((_, character))
                        if character.is_ascii_alphabetic()
                            || character == '_'
                            || (character.is_ascii_digit() && !name.is_empty()) =>
                    {
                        name.push(character);
                    }
                    // Also a lookbehind (`(?<=` and `(?<!`)
                    _ => return Err(TranslationError::new("(?<", name_position)),
                }
            }
            translation.push('<');
            translation.push_str(&name);
            translation.push('>');
        }
        _ => return Err(TranslationError::new("(?", question_mark_position)),
    }
    Ok(())
}

/// `{n}`, `{n,}` and `{n,m}`. JavaScript reads a different `{` as a character.
fn translate_quantifier(
    characters: &mut Characters,
    start_position: usize,
    translation: &mut String,
) -> Result<(), TranslationError> {
    let mut quantifier = String::from("{");
    let mut has_comma = false;
    loop {
        match characters.next() {
            Some((_, digit)) if digit.is_ascii_digit() => quantifier.push(digit),
            Some((_, ',')) if !has_comma && quantifier.len() > 1 => {
                has_comma = true;
                quantifier.push(',');
            }
            Some((_, '}')) if quantifier.len() > 1 => {
                quantifier.push('}');
                translation.push_str(&quantifier);
                return Ok(());
            }
            _ => return Err(TranslationError::new("{", start_position)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LineAnchors, translate};
    use fancy_regex::Regex;

    fn compile(source: &str, line_anchors: LineAnchors) -> Regex {
        Regex::new(&translate(source, line_anchors).unwrap()).unwrap()
    }

    #[test]
    fn keeps_the_character_classes_of_javascript() {
        let digits = compile(r"^[\d\-T:.Z]+$", LineAnchors::WholeText);
        assert!(digits.is_match("2026-11-23T17:32:05.001Z").unwrap());
        assert!(!digits.is_match("2026-11-23T17:32:05.00\u{0661}Z").unwrap());

        let word = compile(r"^\w+$", LineAnchors::WholeText);
        assert!(word.is_match("pub_euw1b").unwrap());
        assert!(!word.is_match("pub_euw1b_\u{fc}").unwrap());

        let any = compile(r"^a.b$", LineAnchors::WholeText);
        assert!(any.is_match("a\u{1F600}b").unwrap());
        for terminator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            assert!(!any.is_match(&format!("a{terminator}b")).unwrap());
        }

        let angle_brackets = compile(r"\<Join PU\>", LineAnchors::WholeText);
        assert!(angle_brackets.is_match("a<Join PU>b").unwrap());
    }

    #[test]
    fn keeps_the_line_anchors_of_javascript() {
        let multiline = compile(r"^b.*$", LineAnchors::Multiline);
        for terminator in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            let text = format!("a{terminator}bc{terminator}d");
            let found = multiline.find(&text).unwrap().unwrap();
            assert_eq!(found.as_str(), "bc");
        }

        let whole_text = compile(r"^b.*$", LineAnchors::WholeText);
        assert!(!whole_text.is_match("a\nbc").unwrap());
        assert!(!whole_text.is_match("bc\nd").unwrap());
        assert!(whole_text.is_match("bc").unwrap());
    }

    #[test]
    fn refuses_unknown_constructs() {
        for source in [
            r"\s", r"\b", r"\D", r"(?<=a)b", r"(?<!a)b", r"[]", r"[^]", r"[a-\d]", r"[\d-a]",
            r"[a--b]", r"a{,2}", r"a]", r"(?i)a", r"\1", r"[a",
        ] {
            assert!(
                translate(source, LineAnchors::Multiline).is_err(),
                "{source}"
            );
        }
    }
}
