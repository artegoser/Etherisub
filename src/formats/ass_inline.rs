use std::ops::Range;

use super::ass::tags_iter;
use crate::model::{AssOverride, Cue};

#[derive(Clone, Copy)]
pub enum Emphasis {
    Bold,
    Italic,
    Underline,
    Strike,
}

impl Emphasis {
    pub fn name(self) -> (&'static str, &'static str) {
        match self {
            Self::Bold => ("b", "bold"),
            Self::Italic => ("i", "italic"),
            Self::Underline => ("u", "underline"),
            Self::Strike => ("s", "strikethrough"),
        }
    }

    fn base(self, cue: &Cue) -> bool {
        match self {
            Self::Bold => cue.bold,
            Self::Italic => cue.italic,
            Self::Underline => cue.underline,
            Self::Strike => cue.strike,
        }
    }

    fn at(self, cue: &Cue, character: usize) -> bool {
        let base = self.base(cue);
        cue.layout
            .ass_overrides
            .iter()
            .take_while(|tag| tag.character <= character)
            .flat_map(|tag| tags_iter(&tag.code))
            .fold(base, |active, (name, value)| {
                if name == self.name().0 {
                    value.trim().parse::<i32>().map_or(base, |value| value != 0)
                } else if name == "r" {
                    base
                } else {
                    active
                }
            })
    }

    pub fn active(self, cue: &Cue, byte: usize) -> bool {
        self.at(cue, cue.text[..byte].chars().count())
    }

    pub fn toggle(self, cue: &mut Cue, bytes: Range<usize>) {
        if bytes.is_empty() {
            return;
        }
        let start = cue.text[..bytes.start].chars().count();
        let end = start + cue.text[bytes].chars().count();
        let apply = !self.at(cue, start);
        let restore = self.at(cue, end);
        let name = self.name().0;
        let code = format!("\\{name}{}", u8::from(apply));
        let tags = &mut cue.layout.ass_overrides;
        let from = tags.partition_point(|tag| tag.character <= start);
        tags.insert(
            from,
            AssOverride {
                character: start,
                code: code.clone(),
            },
        );
        let until = tags.partition_point(|tag| tag.character < end);
        for tag in &mut tags[from + 1..until] {
            if tags_iter(&tag.code).any(|(tag, _)| tag == name || tag == "r") {
                tag.code.push_str(&code);
            }
        }
        let after = tags.partition_point(|tag| tag.character <= end);
        if after == 0
            || !tags[until..after]
                .iter()
                .any(|tag| tags_iter(&tag.code).any(|(tag, _)| tag == name || tag == "r"))
        {
            tags.insert(
                after,
                AssOverride {
                    character: end,
                    code: format!("\\{name}{}", u8::from(restore)),
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styles_only_the_selection_and_keeps_offsets_on_edit() {
        let mut cue = Cue::new(1, 0.0, 1.0, "αβγ");
        Emphasis::Bold.toggle(&mut cue, "α".len().."αβ".len());
        assert!(!Emphasis::Bold.active(&cue, 0));
        assert!(Emphasis::Bold.active(&cue, "α".len()));
        assert!(!Emphasis::Bold.active(&cue, "αβ".len()));
        cue.replace_text("extra αβγ");
        assert!(Emphasis::Bold.active(&cue, "extra α".len()));
        assert!(!Emphasis::Bold.active(&cue, "extra αβ".len()));
    }
}
