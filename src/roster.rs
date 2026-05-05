/// roster.rs — CSV shift roster loader and shift window resolver
///
/// Shift effective assignment windows (incoming shift wins the 30-min overlap):
///   Morning:   06:00 – 14:00  (official: 06:00–14:30)
///   Afternoon: 14:00 – 22:00  (official: 14:00–22:30)
///   Night:     22:00 – 06:00  (official: 22:00–06:30 next day)
///
/// CSV format (file: roster_YYYY-MM.csv):
///   day,morning,afternoon,night
///   1,ENG001/ENG002,ENG003,ENG004/ENG005
///   2,ENG001,ENG002/ENG003,ENG004
///   ...

use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, Timelike};
use chrono_tz::Tz;
use serde::Serialize;
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ShiftKind {
    Morning,
    Afternoon,
    Night,
}

impl ShiftKind {
    pub fn name(&self) -> &'static str {
        match self {
            ShiftKind::Morning   => "Morning",
            ShiftKind::Afternoon => "Afternoon",
            ShiftKind::Night     => "Night",
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            ShiftKind::Morning   => "morning",
            ShiftKind::Afternoon => "afternoon",
            ShiftKind::Night     => "night",
        }
    }

    pub fn index(&self) -> usize {
        match self {
            ShiftKind::Morning   => 0,
            ShiftKind::Afternoon => 1,
            ShiftKind::Night     => 2,
        }
    }
}

pub struct ShiftInfo {
    pub kind:       ShiftKind,
    pub display:    String,   // "Morning"
    pub ends_at:    String,   // "14:00" — effective end (when next shift takes over)
    pub starts_at:  String,   // "06:00" — effective start
}

/// Day entry used for JSON display in the dashboard.
#[derive(Debug, Clone, Serialize)]
pub struct DayEntry {
    pub day:       u32,
    pub morning:   Vec<String>,
    pub afternoon: Vec<String>,
    pub night:     Vec<String>,
}

/// Internal roster: day → [morning_engineers, afternoon_engineers, night_engineers]
pub type DayRoster = HashMap<u32, [Vec<String>; 3]>;

// ---------------------------------------------------------------------------
// Shift window resolver
// ---------------------------------------------------------------------------

/// Determine which shift is currently active based on IST time.
///
/// Effective boundaries (inclusive start, exclusive end):
///   Morning:   [360, 840)  minutes from midnight  →  06:00–14:00
///   Afternoon: [840, 1320) minutes from midnight  →  14:00–22:00
///   Night:     everything else                    →  22:00–06:00
pub fn current_shift_info(now: &DateTime<Tz>) -> ShiftInfo {
    let mins = now.hour() * 60 + now.minute();

    let (kind, starts_at, ends_at) = if mins >= 360 && mins < 840 {
        (ShiftKind::Morning,   "06:00", "14:00")
    } else if mins >= 840 && mins < 1320 {
        (ShiftKind::Afternoon, "14:00", "22:00")
    } else {
        (ShiftKind::Night,     "22:00", "06:00")
    };

    ShiftInfo {
        display:   kind.name().to_string(),
        ends_at:   ends_at.to_string(),
        starts_at: starts_at.to_string(),
        kind,
    }
}

// ---------------------------------------------------------------------------
// CSV parsing (shared between file load and upload handler)
// ---------------------------------------------------------------------------

pub fn parse_csv_content(content: &str) -> Result<DayRoster> {
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(true)
        .from_reader(content.as_bytes());

    let mut roster = DayRoster::new();

    for result in reader.records() {
        let record = result.map_err(|e| anyhow!("CSV parse error: {}", e))?;

        let day_str = record.get(0).ok_or_else(|| anyhow!("Missing 'day' column"))?;
        let day: u32 = day_str
            .trim()
            .parse()
            .map_err(|_| anyhow!("Invalid day value: '{}'", day_str))?;

        let morning   = parse_cell(record.get(1).unwrap_or(""));
        let afternoon = parse_cell(record.get(2).unwrap_or(""));
        let night     = parse_cell(record.get(3).unwrap_or(""));

        roster.insert(day, [morning, afternoon, night]);
    }

    if roster.is_empty() {
        return Err(anyhow!("Roster CSV has no data rows"));
    }

    Ok(roster)
}

fn parse_cell(cell: &str) -> Vec<String> {
    cell.split('/')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

pub fn roster_to_day_entries(roster: &DayRoster) -> Vec<DayEntry> {
    let mut days: Vec<DayEntry> = roster
        .iter()
        .map(|(day, slots)| DayEntry {
            day:       *day,
            morning:   slots[0].clone(),
            afternoon: slots[1].clone(),
            night:     slots[2].clone(),
        })
        .collect();
    days.sort_by_key(|d| d.day);
    days
}

// ---------------------------------------------------------------------------
// RosterManager
// ---------------------------------------------------------------------------

pub struct RosterManager {
    roster_dir:      String,
    loaded_month:    Option<String>,
    current_roster:  Option<DayRoster>,
    next_month_key:  Option<String>,
    next_loaded:     bool,
}

impl RosterManager {
    pub fn new(roster_dir: &str) -> Self {
        Self {
            roster_dir:     roster_dir.to_string(),
            loaded_month:   None,
            current_roster: None,
            next_month_key: None,
            next_loaded:    false,
        }
    }

    pub fn roster_path(&self, month: &str) -> String {
        format!("{}/roster_{}.csv", self.roster_dir, month)
    }

    /// Get the engineers on duty for the given moment and shift.
    /// Also triggers CSV (re)loading if the month changed.
    pub fn get_engineers(
        &mut self,
        now: &DateTime<Tz>,
        shift: ShiftKind,
    ) -> Result<Vec<String>> {
        let month = now.format("%Y-%m").to_string();

        // (Re)load current month if needed
        if self.loaded_month.as_deref() != Some(&month) {
            let path = self.roster_path(&month);
            let content = std::fs::read_to_string(&path)
                .map_err(|_| anyhow!("Roster file not found: {}. Drop roster_{}.csv in the app folder.", path, month))?;
            let roster = parse_csv_content(&content)?;
            self.current_roster = Some(roster);
            self.loaded_month   = Some(month.clone());
            tracing::info!("Loaded roster for {}", month);

            // Attempt to pre-load next month
            let next = next_month(&month);
            let next_path = self.roster_path(&next);
            match std::fs::read_to_string(&next_path).and_then(|c| {
                parse_csv_content(&c).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
            }) {
                Ok(_) => {
                    self.next_month_key = Some(next.clone());
                    self.next_loaded    = true;
                    tracing::info!("Pre-loaded next month roster ({})", next);
                }
                Err(_) => {
                    self.next_month_key = Some(next.clone());
                    self.next_loaded    = false;
                    if is_last_day_of_month(now) {
                        tracing::warn!(
                            "⚠  Next month's roster not found. Drop roster_{}.csv before midnight.",
                            next
                        );
                    }
                }
            }
        }

        let roster = self
            .current_roster
            .as_ref()
            .ok_or_else(|| anyhow!("No roster loaded for {}", month))?;

        // Night shift crosses midnight: at 00:00–05:59 IST the shift
        // belongs to the *previous* calendar day's night slot.
        let roster_day = if shift == ShiftKind::Night && now.hour() < 6 {
            now.date_naive()
                .pred_opt()
                .map(|d| d.day())
                .unwrap_or(now.day())
        } else {
            now.day()
        };

        let slots = roster
            .get(&roster_day)
            .ok_or_else(|| anyhow!("No roster entry for day {} in {}", roster_day, month))?;

        Ok(slots[shift.index()].clone())
    }

    /// Returns a copy of the current month's roster as DayEntries (for display).
    #[allow(dead_code)]
    pub fn current_day_entries(&self) -> Vec<DayEntry> {
        match &self.current_roster {
            Some(r) => roster_to_day_entries(r),
            None    => vec![],
        }
    }

    #[allow(dead_code)]
    pub fn loaded_month(&self) -> Option<&str> {
        self.loaded_month.as_deref()
    }

    pub fn next_month_key(&self) -> Option<&str> {
        self.next_month_key.as_deref()
    }

    pub fn next_loaded(&self) -> bool {
        self.next_loaded
    }

    /// Called by the upload handler after a new roster file is written to disk.
    #[allow(dead_code)]
    pub fn invalidate(&mut self) {
        self.loaded_month = None;
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn next_month(month: &str) -> String {
    // month is "YYYY-MM"
    let parts: Vec<&str> = month.split('-').collect();
    if parts.len() != 2 {
        return month.to_string();
    }
    let year:  i32 = parts[0].parse().unwrap_or(2025);
    let mon:   u32 = parts[1].parse().unwrap_or(1);
    if mon == 12 {
        format!("{}-01", year + 1)
    } else {
        format!("{}-{:02}", year, mon + 1)
    }
}

fn is_last_day_of_month(now: &DateTime<Tz>) -> bool {
    now.date_naive()
        .succ_opt()
        .map(|d| d.month() != now.month())
        .unwrap_or(false)
}
