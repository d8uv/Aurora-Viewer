// Original copyright notices of the code this file ports or follows, from the
// Second Life viewer and Firestorm sources (indra/):
//   newview/ao.cpp
//     Copyright (C) 2010, Linden Research, Inc.
//     Copyright (C) 2011, Zi Ree @ Second Life
//     originally LGPL 2.1 only
//   newview/aoengine.cpp, newview/aoengine.h, newview/aoset.cpp,
//   newview/aoset.h
//     Copyright (C) 2011, Zi Ree @ Second Life
//     originally LGPL 2.1 only
// Firestorm's changes to these sources: Copyright (C) The Phoenix Firestorm
// Project, Inc. Translated to Rust and modified by the Aurora Viewer
// contributors from October 2026 on (dates in the Git history). LGPL 2.1 code
// is distributed here under GPL-3.0-or-later.
// See NOTICE.md.

//! AO folder options and selection clocks, shared with the terminal viewer
//! without depending on inventory, animation assets or rendering.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cycle {
    pub cycle: bool,
    pub random: bool,
    pub seconds: f32,
}

impl Cycle {
    pub const DEFAULT_SECONDS: f32 = 30.0;

    pub fn parse(params: &[&str]) -> Self {
        let seconds = params
            .iter()
            .find_map(|p| p.strip_prefix("CT").and_then(|v| v.parse::<f32>().ok()))
            .unwrap_or(0.0);
        Self {
            cycle: params.contains(&"CY"),
            random: params.contains(&"RN"),
            seconds: if seconds.is_finite() { seconds.clamp(0.0, 86400.0) } else { 0.0 },
        }
    }

    pub fn suffix(&self) -> String {
        let mut s = String::new();
        if self.seconds.is_finite() && self.seconds > 0.0 {
            s.push_str(&format!(":CT{:.2}", self.seconds.clamp(0.0, 86400.0)));
        }
        if self.cycle {
            s.push_str(":CY");
        }
        if self.random {
            s.push_str(":RN");
        }
        s
    }

    /// The quick control arms 30 seconds when enabling an entry-only cycle.
    pub fn toggled(&self) -> Self {
        let mut cycle = self.clone();
        cycle.cycle = !cycle.cycle;
        if cycle.cycle && cycle.seconds <= 0.0 {
            cycle.seconds = Self::DEFAULT_SECONDS;
        }
        cycle
    }
}

#[derive(Default)]
pub(super) struct Cursor {
    pub(super) index: usize,
    pub(super) signal: Option<Instant>,
    pub(super) next: Option<Instant>,
    pub(super) manual: bool,
    pub(super) choice_changed: bool,
    pub(super) cycle: Option<Cycle>,
}

impl Cursor {
    pub(super) fn pick(
        &mut self,
        len: usize,
        cycle: &Cycle,
        signal: Instant,
        now: Instant,
        roll: &mut impl FnMut(usize) -> usize,
    ) -> Option<(usize, bool)> {
        if len == 0 {
            return None;
        }
        self.index = self.index.min(len - 1);
        let entered = self.signal != Some(signal);
        let timeout = self.next.is_some_and(|t| now >= t);
        if (entered || timeout) && cycle.cycle && !self.manual {
            self.index = if cycle.random { roll(len) % len } else { (self.index + 1) % len };
        }
        let changed = entered || timeout || self.manual;
        self.choice_changed |= changed;
        let config_changed = self.cycle.as_ref() != Some(cycle);
        if changed || config_changed {
            self.signal = Some(signal);
            self.next = if cycle.cycle && cycle.seconds.is_finite() && cycle.seconds > 0.0 {
                now.checked_add(Duration::from_secs_f32(cycle.seconds.clamp(0.01, 86400.0)))
            } else {
                None
            };
            self.manual = false;
            self.cycle = Some(cycle.clone());
        }
        Some((self.index, changed))
    }
}
