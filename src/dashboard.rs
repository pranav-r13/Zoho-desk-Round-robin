/// dashboard.rs — Axum HTTP server powering the SOC console
///
/// Endpoints:
///   GET  /                      → single-file HTML dashboard
///   GET  /api/state             → live JSON state (polled every 5 s)
///   POST /api/control           → {"action": "start" | "stop"} — pause/resume poller
///   GET  /api/roster?month=…    → roster table for a given month
///   POST /api/roster/upload     → save a new roster CSV to disk
///   GET  /api/roster/status     → which months have roster files on disk

use axum::{
    extract::{Query, State as AxumState},
    http::StatusCode,
    response::{Html, IntoResponse, Json},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::Arc};
use tokio::sync::RwLock;
use tower_http::cors::CorsLayer;
use anyhow::Result;

use crate::roster::{parse_csv_content, roster_to_day_entries, DayEntry};

// ---------------------------------------------------------------------------
// Embedded HTML (compiled into the binary)
// ---------------------------------------------------------------------------

const DASHBOARD_HTML: &str = include_str!("dashboard.html");

// ---------------------------------------------------------------------------
// Shared state (Arc<RwLock<AppState>> shared between poller + HTTP server)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Default)]
pub struct EngineerStat {
    pub id:                  String,
    pub assigned_this_shift: u32,
    pub assigned_today:      u32,
}

#[derive(Debug, Clone, Serialize)]
pub struct AssignmentEntry {
    pub ticket_id:     String,
    pub ticket_number: String,
    pub subject:       String,
    pub assignee_id:   String,
    pub at:            String,   // "HH:MM:SS"
    pub success:       bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct AppState {
    // Live view
    pub current_shift:        String,
    pub shift_starts_at:      String,
    pub shift_ends_at:        String,
    pub next_poll_in_secs:    u64,
    pub last_poll_at:         Option<String>,
    pub engineers:            Vec<EngineerStat>,
    pub recent_assignments:   VecDeque<AssignmentEntry>,
    pub total_assigned_today: u64,
    pub status:               String,
    pub last_error:           Option<String>,

    // Poller control
    pub paused: bool,

    // Roster metadata (shown in roster tab)
    pub roster_dir:        String,
    pub current_month:     String,
    pub next_month:        String,
    pub next_roster_ready: bool,

    // Per-engineer daily totals (for stats tab)
    pub daily_stats: Vec<EngineerStat>,

    #[serde(skip)]
    pub log_size: usize,

    #[serde(skip)]
    pub current_day: u32,
}

impl AppState {
    pub fn new(roster_dir: &str, log_size: usize) -> Self {
        Self {
            current_shift:        String::new(),
            shift_starts_at:      String::new(),
            shift_ends_at:        String::new(),
            next_poll_in_secs:    0,
            last_poll_at:         None,
            engineers:            vec![],
            recent_assignments:   VecDeque::with_capacity(log_size),
            total_assigned_today: 0,
            status:               "starting".to_string(),
            last_error:           None,
            roster_dir:           roster_dir.to_string(),
            current_month:        String::new(),
            next_month:           String::new(),
            next_roster_ready:    false,
            daily_stats:          vec![],
            log_size,
            current_day:          0,
        }
    }

    /// Called at the start of each cycle with the shift name + active engineers.
    /// Resets per-shift counts if the shift changed; preserves them otherwise.
    pub fn update_shift(
        &mut self,
        shift_name:  &str,
        starts_at:   &str,
        ends_at:     &str,
        eng_ids:     &[String],
        day:         u32,
        month:       &str,
    ) {
        let shift_changed = self.current_shift != shift_name;
        let day_changed   = self.current_day   != day;

        // Reset daily totals on new day
        if day_changed {
            self.total_assigned_today = 0;
            self.daily_stats.clear();
            self.current_day = day;
        }

        // Rebuild engineer list; reset shift counts on shift change
        let existing_shift: std::collections::HashMap<String, u32> = self
            .engineers
            .iter()
            .map(|e| (e.id.clone(), e.assigned_this_shift))
            .collect();
        let existing_day: std::collections::HashMap<String, u32> = self
            .daily_stats
            .iter()
            .map(|e| (e.id.clone(), e.assigned_today))
            .collect();

        self.engineers = eng_ids
            .iter()
            .map(|id| EngineerStat {
                id: id.clone(),
                assigned_this_shift: if shift_changed {
                    0
                } else {
                    *existing_shift.get(id).unwrap_or(&0)
                },
                assigned_today: *existing_day.get(id).unwrap_or(&0),
            })
            .collect();

        // Sync daily_stats to include all ever-seen engineers today
        for id in eng_ids {
            if !self.daily_stats.iter().any(|e| &e.id == id) {
                self.daily_stats.push(EngineerStat {
                    id:                  id.clone(),
                    assigned_this_shift: 0,
                    assigned_today:      *existing_day.get(id).unwrap_or(&0),
                });
            }
        }

        self.current_shift   = shift_name.to_string();
        self.shift_starts_at = starts_at.to_string();
        self.shift_ends_at   = ends_at.to_string();
        self.current_month   = month.to_string();
    }

    /// Record completed assignments into the live log and update counts.
    pub fn record_assignments(&mut self, entries: &[AssignmentEntry]) {
        for entry in entries {
            if entry.success {
                self.total_assigned_today += 1;

                // Shift count
                if let Some(e) = self.engineers.iter_mut().find(|e| e.id == entry.assignee_id) {
                    e.assigned_this_shift += 1;
                    e.assigned_today      += 1;
                }
                // Daily stats
                if let Some(e) = self.daily_stats.iter_mut().find(|e| e.id == entry.assignee_id) {
                    e.assigned_today += 1;
                }
            }

            self.recent_assignments.push_front(entry.clone());
            if self.recent_assignments.len() > self.log_size {
                self.recent_assignments.pop_back();
            }
        }
    }
}

pub type SharedState = Arc<RwLock<AppState>>;

// ---------------------------------------------------------------------------
// Route handlers
// ---------------------------------------------------------------------------

async fn serve_html() -> Html<&'static str> {
    Html(DASHBOARD_HTML)
}

async fn api_state(AxumState(state): AxumState<SharedState>) -> impl IntoResponse {
    let s = state.read().await;
    Json(s.clone())
}

#[derive(Deserialize)]
struct RosterQuery {
    month: Option<String>,
}

#[derive(Serialize)]
struct RosterResponse {
    month:  String,
    loaded: bool,
    days:   Vec<DayEntry>,
}

async fn api_roster(
    AxumState(state): AxumState<SharedState>,
    Query(params): Query<RosterQuery>,
) -> impl IntoResponse {
    let roster_dir = {
        let s = state.read().await;
        s.roster_dir.clone()
    };

    let month = params.month.unwrap_or_else(|| {
        chrono::Utc::now()
            .with_timezone(&chrono_tz::Asia::Kolkata)
            .format("%Y-%m")
            .to_string()
    });

    let path = format!("{}/roster_{}.csv", roster_dir, month);

    match std::fs::read_to_string(&path) {
        Ok(content) => match parse_csv_content(&content) {
            Ok(roster) => Json(RosterResponse {
                month,
                loaded: true,
                days: roster_to_day_entries(&roster),
            })
            .into_response(),
            Err(e) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                format!("CSV parse error: {}", e),
            )
                .into_response(),
        },
        Err(_) => Json(RosterResponse {
            month,
            loaded: false,
            days: vec![],
        })
        .into_response(),
    }
}

// ---------------------------------------------------------------------------
// POST /api/control  — start / stop the assignment poller
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct ControlBody {
    action: String, // "start" | "stop"
}

#[derive(Serialize)]
struct ControlResponse {
    success: bool,
    paused:  bool,
    message: String,
}

async fn api_control(
    AxumState(state): AxumState<SharedState>,
    Json(body): Json<ControlBody>,
) -> impl IntoResponse {
    match body.action.as_str() {
        "stop" => {
            let mut s = state.write().await;
            s.paused = true;
            s.status = "paused".to_string();
            tracing::info!("Poller paused via dashboard");
            Json(ControlResponse {
                success: true,
                paused:  true,
                message: "Assignment poller paused.".to_string(),
            })
        }
        "start" => {
            let mut s = state.write().await;
            s.paused = false;
            s.status = "running".to_string();
            tracing::info!("Poller resumed via dashboard");
            Json(ControlResponse {
                success: true,
                paused:  false,
                message: "Assignment poller resumed.".to_string(),
            })
        }
        other => {
            Json(ControlResponse {
                success: false,
                paused:  state.read().await.paused,
                message: format!("Unknown action: '{}'. Use 'start' or 'stop'.", other),
            })
        }
    }
}

#[derive(Deserialize)]
struct UploadBody {
    month:   String,
    content: String,
}

#[derive(Serialize)]
struct UploadResponse {
    success: bool,
    message: String,
}

async fn api_upload(
    AxumState(state): AxumState<SharedState>,
    Json(body): Json<UploadBody>,
) -> impl IntoResponse {
    // Validate month format
    if !body.month.len() == 7
        || !body.month.chars().nth(4).map(|c| c == '-').unwrap_or(false)
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(UploadResponse {
                success: false,
                message: "Invalid month format. Use YYYY-MM.".to_string(),
            }),
        );
    }

    // Validate CSV content
    if let Err(e) = parse_csv_content(&body.content) {
        return (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(UploadResponse {
                success: false,
                message: format!("Invalid CSV: {}", e),
            }),
        );
    }

    let roster_dir = {
        let s = state.read().await;
        s.roster_dir.clone()
    };

    let path = format!("{}/roster_{}.csv", roster_dir, body.month);

    match std::fs::write(&path, &body.content) {
        Ok(_) => {
            tracing::info!("Roster for {} uploaded → {}", body.month, path);

            // Update dashboard state so "next roster ready" reflects immediately
            {
                let mut s = state.write().await;
                if body.month == s.next_month {
                    s.next_roster_ready = true;
                }
            }

            (
                StatusCode::OK,
                Json(UploadResponse {
                    success: true,
                    message: format!("Roster for {} saved successfully.", body.month),
                }),
            )
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(UploadResponse {
                success: false,
                message: format!("Failed to save file: {}", e),
            }),
        ),
    }
}

#[derive(Serialize)]
struct RosterStatus {
    current_month: String,
    current_ready: bool,
    next_month:    String,
    next_ready:    bool,
}

async fn api_roster_status(AxumState(state): AxumState<SharedState>) -> impl IntoResponse {
    let s = state.read().await;
    Json(RosterStatus {
        current_month: s.current_month.clone(),
        current_ready: !s.current_month.is_empty(),
        next_month:    s.next_month.clone(),
        next_ready:    s.next_roster_ready,
    })
}

// ---------------------------------------------------------------------------
// Server entry point
// ---------------------------------------------------------------------------

pub async fn serve(state: SharedState, port: u16) -> Result<()> {
    let app = Router::new()
        .route("/",                   get(serve_html))
        .route("/api/state",          get(api_state))
        .route("/api/control",        post(api_control))
        .route("/api/roster",         get(api_roster))
        .route("/api/roster/upload",  post(api_upload))
        .route("/api/roster/status",  get(api_roster_status))
        .layer(CorsLayer::permissive())
        .with_state(state);

    let addr = format!("0.0.0.0:{}", port);
    tracing::info!("Dashboard → http://localhost:{}", port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
