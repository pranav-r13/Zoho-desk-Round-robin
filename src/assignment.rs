/// assignment.rs — Round-robin ticket assignment with persistent state
///
/// State is written to state.json after every cycle so the round-robin
/// pointer survives process restarts.  The counter resets to 0 whenever
/// the shift, day, or month changes.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::fs;

use crate::roster::ShiftKind;

#[derive(Debug, Serialize, Deserialize, Default)]
pub struct RoundRobin {
    /// "morning" | "afternoon" | "night"
    pub current_shift: String,
    pub current_day:   u32,
    pub current_month: String,
    /// Next engineer index (modulo len)
    pub rr_index:      usize,
}

const STATE_FILE: &str = "state.json";

impl RoundRobin {
    /// Load persisted state, or start fresh.
    pub fn load_or_default() -> Self {
        match fs::read_to_string(STATE_FILE) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Persist current state to disk.
    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        fs::write(STATE_FILE, json)?;
        Ok(())
    }

    /// Reset the round-robin counter if the shift, day, or month changed.
    pub fn maybe_reset(&mut self, shift: ShiftKind, day: u32, month: &str) {
        let shift_str = shift.as_str().to_string();
        if self.current_shift != shift_str
            || self.current_day != day
            || self.current_month != month
        {
            tracing::info!(
                "Shift change detected ({}/{}/{} → {}/{}/{}). Resetting round-robin.",
                self.current_month, self.current_day, self.current_shift,
                month, day, shift_str
            );
            self.current_shift = shift_str;
            self.current_day   = day;
            self.current_month = month.to_string();
            self.rr_index      = 0;
        }
    }

    /// Returns `(ticket_id, engineer_id)` pairs in round-robin order.
    /// The internal counter is advanced but NOT saved — caller must call `.save()`.
    pub fn assign(
        &mut self,
        ticket_ids: &[String],
        engineers:  &[String],
    ) -> Vec<(String, String)> {
        if engineers.is_empty() || ticket_ids.is_empty() {
            return vec![];
        }

        let mut pairs = Vec::with_capacity(ticket_ids.len());
        for tid in ticket_ids {
            let eng = engineers[self.rr_index % engineers.len()].clone();
            pairs.push((tid.clone(), eng));
            self.rr_index += 1;
        }
        pairs
    }
}
