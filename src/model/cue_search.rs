use std::ops::Range;

use regex::{Regex, RegexBuilder};

use super::Cue;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

pub(crate) struct Matcher {
    pattern: Regex,
    expand_captures: bool,
}

impl Matcher {
    pub fn new(query: &str, options: Options) -> Result<Self, regex::Error> {
        let pattern = if options.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        let pattern = if options.whole_word {
            format!(r"\b(?:{pattern})\b")
        } else {
            pattern
        };
        Ok(Self {
            pattern: RegexBuilder::new(&pattern)
                .case_insensitive(!options.case_sensitive)
                .size_limit(1024 * 1024)
                .build()?,
            expand_captures: options.regex,
        })
    }

    pub fn ranges<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.pattern.find_iter(text).map(|hit| hit.range())
    }

    pub fn replacement_spans(
        &self,
        text: &str,
        only: Option<&Range<usize>>,
        replacement: &str,
    ) -> Vec<(Range<usize>, String)> {
        let accepts = |range: &Range<usize>| only.is_none_or(|only| only == range);
        if self.expand_captures {
            self.pattern
                .captures_iter(text)
                .filter_map(|captures| {
                    let hit = captures.get(0)?;
                    if !accepts(&hit.range()) {
                        return None;
                    }
                    let mut value = String::new();
                    captures.expand(replacement, &mut value);
                    (value != hit.as_str()).then(|| (hit.range(), value))
                })
                .collect()
        } else {
            self.pattern
                .find_iter(text)
                .filter(|hit| accepts(&hit.range()) && hit.as_str() != replacement)
                .map(|hit| (hit.range(), replacement.to_owned()))
                .collect()
        }
    }
}

pub(crate) fn replace_spans(cue: &mut Cue, spans: Vec<(Range<usize>, String)>) {
    for (range, value) in spans.into_iter().rev() {
        cue.replace_text_span(range, &value);
    }
}

#[cfg(test)]
mod tests {
    use super::{Matcher, Options, replace_spans};
    use crate::model::{
        Cue,
        formatting::{Change, FormatChange},
    };

    #[test]
    fn whole_word_and_case_options_keep_unicode_byte_ranges() {
        let text = "Привет привет непривет. (привет)";
        let mut options = Options {
            whole_word: true,
            ..Default::default()
        };
        let found = |matcher: Matcher| {
            matcher
                .ranges(text)
                .map(|range| &text[range])
                .collect::<Vec<_>>()
        };
        assert_eq!(
            found(Matcher::new("привет", options).unwrap()),
            ["Привет", "привет", "привет"]
        );
        options.case_sensitive = true;
        assert_eq!(
            found(Matcher::new("привет", options).unwrap()),
            ["привет", "привет"]
        );
        assert!(
            Matcher::new(
                "[",
                Options {
                    regex: true,
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert_eq!(
            Matcher::new("[", Options::default())
                .unwrap()
                .ranges("a[b")
                .next(),
            Some(1..2)
        );
    }

    #[test]
    fn regex_replace_preserves_style_offsets_and_literal_dollars() {
        let mut cue = Cue::new(1, 0.0, 3.0, "e12 e34 tail");
        cue.layout.formatting.push(FormatChange {
            character: 8,
            changes: vec![Change::Italic(true)],
        });
        let matcher = Matcher::new(
            r"e(\d+)",
            Options {
                regex: true,
                ..Default::default()
            },
        )
        .unwrap();
        let spans = matcher.replacement_spans(&cue.text, None, "$1!");
        replace_spans(&mut cue, spans);
        assert_eq!(cue.text, "12! 34! tail");
        assert_eq!(cue.layout.formatting[0].character, 8);
        let matcher = Matcher::new("12!", Options::default()).unwrap();
        let spans = matcher.replacement_spans(&cue.text, Some(&(0..3)), "$1");
        replace_spans(&mut cue, spans);
        assert_eq!(cue.text, "$1 34! tail");
        assert_eq!(cue.layout.formatting[0].character, 7);
    }
}
