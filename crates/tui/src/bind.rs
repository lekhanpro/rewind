//! Keys of the user's own: one key stands for another, or for a command.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Does {
    Key(KeyEvent),
    /// Its name and what comes after it.
    Command(String, String),
    Nothing,
}

/// What the user has set, in the order of the names.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bindings(Vec<Bound>);

#[derive(Clone, Debug, PartialEq)]
struct Bound {
    key: (KeyCode, KeyModifiers),
    /// As the user wrote both, for the help.
    said: (String, String),
    does: Does,
}

const NAMES: [(&str, KeyCode); 17] = [
    ("enter", KeyCode::Enter),
    ("esc", KeyCode::Esc),
    ("tab", KeyCode::Tab),
    ("space", KeyCode::Char(' ')),
    ("backspace", KeyCode::Backspace),
    ("delete", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
    ("plus", KeyCode::Char('+')),
    ("minus", KeyCode::Char('-')),
];

/// Terminals differ in how they tell of shift with a letter or with tab.
fn plain(code: KeyCode, mut mods: KeyModifiers) -> (KeyCode, KeyModifiers) {
    mods &= KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
    match code {
        KeyCode::Char(c) if c.is_uppercase() => {
            let low = c.to_lowercase().next().unwrap_or(c);
            (KeyCode::Char(low), mods | KeyModifiers::SHIFT)
        }
        KeyCode::Tab if mods.contains(KeyModifiers::SHIFT) => (KeyCode::BackTab, mods),
        KeyCode::BackTab => (code, mods | KeyModifiers::SHIFT),
        _ => (code, mods),
    }
}

fn key(name: &str) -> Result<(KeyCode, KeyModifiers), String> {
    let (mut rest, mut mods) = (name.trim(), KeyModifiers::NONE);
    while let Some((word, more)) = rest.split_once('+').filter(|p| !p.1.is_empty()) {
        mods |= match word.trim().to_lowercase().as_str() {
            "ctrl" => KeyModifiers::CONTROL,
            "alt" => KeyModifiers::ALT,
            "shift" => KeyModifiers::SHIFT,
            _ => return Err(format!("{name}: before a + stands ctrl, alt or shift")),
        };
        rest = more.trim();
    }
    let low = rest.to_lowercase();
    let mut chars = rest.chars();
    let code = match (chars.next(), chars.next()) {
        // People write Ctrl+S and mean no shift.
        (Some(c), None) => Some(KeyCode::Char(c.to_lowercase().next().unwrap_or(c))),
        _ => {
            let number = low.strip_prefix('f').and_then(|n| n.parse().ok());
            let known = NAMES.iter().find(|n| n.0 == low).map(|n| n.1);
            known.or(number.filter(|n| (1..=24).contains(n)).map(KeyCode::F))
        }
    };
    code.map(|c| plain(c, mods)).ok_or_else(|| {
        format!("{name}: there is no key {rest}. Write it like ctrl+s, alt+enter or f2")
    })
}

impl Bindings {
    pub fn new(wanted: &BTreeMap<String, String>) -> Result<Self, String> {
        let one = |(name, to): (&String, &String)| {
            let key_ = key(name)?;
            let (code, mods) = key_;
            if matches!(code, KeyCode::Char(_))
                && !mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            {
                return Err(format!(
                    "{name}: a letter alone is for writing. Put ctrl or alt before it"
                ));
            }
            if key_ == (KeyCode::Char('c'), KeyModifiers::CONTROL) {
                return Err(format!("{name}: this one always stops and leaves"));
            }
            let does = match to.trim() {
                "none" => Does::Nothing,
                to => match to.strip_prefix('/').filter(|c| !c.trim().is_empty()) {
                    Some(line) => {
                        let (name, args) =
                            line.split_once(char::is_whitespace).unwrap_or((line, ""));
                        Does::Command(name.into(), args.trim().into())
                    }
                    None => {
                        let (code, mods) = key(to)?;
                        Does::Key(KeyEvent::new(code, mods))
                    }
                },
            };
            let said = (name.trim().to_lowercase(), to.trim().into());
            Ok(Bound {
                key: key_,
                said,
                does,
            })
        };
        let all: Vec<Bound> = wanted.iter().map(one).collect::<Result<_, _>>()?;
        for (i, b) in all.iter().enumerate() {
            if let Some(other) = all[..i].iter().find(|o| o.key == b.key) {
                return Err(format!(
                    "{} and {} are the same key",
                    other.said.0, b.said.0
                ));
            }
        }
        Ok(Self(all))
    }

    pub(crate) fn of(&self, k: &KeyEvent) -> Option<&Does> {
        let key = plain(k.code, k.modifiers);
        self.0.iter().find(|b| b.key == key).map(|b| &b.does)
    }

    /// Each key and what it does, for people.
    pub(crate) fn said(&self) -> impl Iterator<Item = &(String, String)> {
        self.0.iter().map(|b| &b.said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(list: &[(&str, &str)]) -> Result<Bindings, String> {
        let own = list.iter().map(|(a, b)| (a.to_string(), b.to_string()));
        Bindings::new(&own.collect())
    }

    #[test]
    fn keys_are_read_as_people_write_them() {
        let b = of(&[
            ("Ctrl+S", "/race 3 make test"),
            ("f2", "alt+enter"),
            ("shift+tab", "none"),
            ("ctrl++", "ctrl+plus"),
        ])
        .unwrap();
        let does = |code, mods| b.of(&KeyEvent::new(code, mods)).cloned();
        let (ctrl, shift) = (KeyModifiers::CONTROL, KeyModifiers::SHIFT);
        let race = Does::Command("race".into(), "3 make test".into());
        assert_eq!(does(KeyCode::Char('s'), ctrl), Some(race));
        let line = KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT);
        assert_eq!(
            does(KeyCode::F(2), KeyModifiers::NONE),
            Some(Does::Key(line))
        );
        // Both ways in which terminals say it.
        assert_eq!(
            does(KeyCode::BackTab, KeyModifiers::NONE),
            Some(Does::Nothing)
        );
        assert_eq!(does(KeyCode::BackTab, shift), Some(Does::Nothing));
        assert!(does(KeyCode::Char('+'), ctrl).is_some());
        assert_eq!(does(KeyCode::Char('s'), KeyModifiers::NONE), None);
    }

    #[test]
    fn what_cannot_work_is_refused_with_a_reason() {
        for (list, why) in [
            (&[("s", "/diff")][..], "a letter alone"),
            (&[("shift+s", "/diff")], "a letter alone"),
            (&[("ctrl+c", "/diff")], "always stops"),
            (&[("cmd+s", "/diff")], "ctrl, alt or shift"),
            (&[("ctrl+foo", "/diff")], "no key foo"),
            (&[("ctrl+s", "save")], "no key save"),
            (&[("CTRL+s", "/diff"), ("ctrl+s", "/apply")], "the same key"),
        ] {
            let e = of(list).unwrap_err();
            assert!(e.contains(why), "{list:?}: {e}");
        }
    }
}
