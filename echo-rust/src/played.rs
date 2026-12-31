// Echo - Copyright (C) 2026 Echocapture and contributors. GPL-3.0-or-later, with the terms in NOTICE.md.
//! Which game was on the screen when: a clip is named after the game it mostly shows, also when that was closed
//! before the clip was saved.
use std::collections::HashMap;

/// Echo looks once a second. Looks further apart than this are two times of playing.
const APART: f64 = 5.0;
/// A game has to fill this much of a clip to name it.
const ENOUGH: f64 = 0.25;
/// Older times of playing are forgotten.
const MOST: usize = 2000;

struct Time {
    pid: u32,
    name: String,
    from: f64,
    to: f64,
}

#[derive(Default)]
pub struct Played(Vec<Time>);

impl Played {
    /// This game is on the screen now.
    pub fn saw(&mut self, pid: u32, name: String, t: f64) {
        if let Some(l) = self.0.last_mut().filter(|l| l.pid == pid && (0.0..APART).contains(&(t - l.to))) {
            (l.name, l.to) = (name, t); // (while it starts, a game's window can still have another title)
            return;
        }
        if self.0.len() >= MOST {
            self.0.drain(..MOST / 2);
        }
        self.0.push(Time { pid, name, from: t - 1.0, to: t });
    }

    /// The game that fills the most of this time, if that's enough to name a clip after it.
    pub fn mostly(&self, from: f64, to: f64) -> Option<String> {
        let mut all = HashMap::<&str, f64>::new();
        for l in &self.0 {
            *all.entry(&l.name).or_default() += (l.to.min(to) - l.from.max(from)).max(0.0);
        }
        let (name, secs) = all.into_iter().max_by(|a, b| a.1.total_cmp(&b.1))?;
        (secs > 0.0 && secs >= (to - from) * ENOUGH).then(|| name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(p: &mut Played, pid: u32, name: &str, from: i32, to: i32) {
        (from + 1..=to).for_each(|t| p.saw(pid, name.into(), t as f64));
    }

    #[test]
    fn a_clip_is_named_after_the_game_it_mostly_shows() {
        let mut p = Played::default();
        assert_eq!(p.mostly(0.0, 1800.0), None);
        play(&mut p, 1, "North", 0, 1322); // 22 minutes, then 8 without a game
        assert_eq!(p.mostly(0.0, 1800.0).as_deref(), Some("North"));
        assert_eq!(p.mostly(1770.0, 1800.0), None, "the last 30 seconds show no game");
        assert_eq!(p.mostly(1300.0, 1360.0).as_deref(), Some("North"), "22 of 60 seconds");
        assert_eq!(p.mostly(1313.0, 1373.0), None, "9 of 60 seconds");
        play(&mut p, 2, "Fukami", 1800, 2000);
        assert_eq!(p.mostly(200.0, 2000.0).as_deref(), Some("North"));
        assert_eq!(p.mostly(1700.0, 2000.0).as_deref(), Some("Fukami"));
    }

    #[test]
    fn a_game_started_again_counts_together_and_takes_its_last_title() {
        let mut p = Played::default();
        play(&mut p, 1, "Loading", 0, 3);
        play(&mut p, 1, "North", 3, 40);
        play(&mut p, 2, "Other", 40, 90);
        play(&mut p, 3, "North", 90, 120);
        assert_eq!(p.mostly(0.0, 120.0).as_deref(), Some("North"), "40 + 30 seconds against 50");
        assert_eq!(p.0.len(), 3);
    }
}
