/// main.rs — SOC Ticket Auto-Assignment Service
///
/// Runs two concurrent tasks:
///   1. Polling loop  — every N seconds, fetches & assigns unassigned tickets
///   2. HTTP server   — serves the SOC dashboard on http://localhost:9999
///
/// See README / .env.sample for configuration.

mod auth;
mod assignment;
mod dashboard;
mod roster;
mod zoho_api;

use std::sync::Arc;
use tokio::sync::RwLock;
use tokio::time::{sleep, Duration, Instant};
use tracing::{error, info, warn};
use anyhow::{anyhow, Result};

use auth::TokenManager;
use assignment::RoundRobin;
use dashboard::{AppState, AssignmentEntry, SharedState};
use roster::RosterManager;
use zoho_api::ZohoClient;

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Config {
    client_id:           String,
    client_secret:       String,
    refresh_token:       String,
    accounts_url:        String,
    org_id:              String,
    soc_dept_id:         String,
    poll_interval_secs:  u64,
    dashboard_port:      u16,
    dashboard_log_size:  usize,
}

impl Config {
    fn from_env() -> Result<Self> {
        Ok(Self {
            client_id: std::env::var("ZOHO_CLIENT_ID")
                .map_err(|_| anyhow!("Missing ZOHO_CLIENT_ID in .env"))?,
            client_secret: std::env::var("ZOHO_CLIENT_SECRET")
                .map_err(|_| anyhow!("Missing ZOHO_CLIENT_SECRET in .env"))?,
            refresh_token: std::env::var("ZOHO_REFRESH_TOKEN")
                .map_err(|_| anyhow!("Missing ZOHO_REFRESH_TOKEN in .env"))?,
            accounts_url: std::env::var("ZOHO_ACCOUNTS_URL")
                .unwrap_or_else(|_| "https://accounts.zoho.in".to_string()),
            org_id: std::env::var("ZOHO_ORG_ID")
                .map_err(|_| anyhow!("Missing ZOHO_ORG_ID in .env"))?,
            soc_dept_id: std::env::var("ZOHO_SOC_DEPT_ID")
                .map_err(|_| anyhow!("Missing ZOHO_SOC_DEPT_ID in .env"))?,
            poll_interval_secs: std::env::var("POLL_INTERVAL_SECS")
                .ok().and_then(|v| v.parse().ok()).unwrap_or(30),
            dashboard_port: std::env::var("DASHBOARD_PORT")
                .ok().and_then(|v| v.parse().ok()).unwrap_or(9999),
            dashboard_log_size: std::env::var("DASHBOARD_LOG_SIZE")
                .ok().and_then(|v| v.parse().ok()).unwrap_or(200),
        })
    }

    fn desk_api_url(&self) -> String {
        self.accounts_url.replace("accounts.", "desk.") + "/api/v1"
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

#[tokio::main]
async fn main() -> Result<()> {
    // Load .env (silently ok if missing — env vars may be set another way)
    dotenvy::dotenv().ok();

    // Structured logging
    tracing_subscriber::fmt()
        .with_target(false)
        .compact()
        .init();

    let config = Config::from_env()?;
    info!("═══════════════════════════════════════════");
    info!("  SOC Ticket Assignment Service");
    info!("  Dashboard → http://localhost:{}", config.dashboard_port);
    info!("  Poll interval: {}s", config.poll_interval_secs);
    info!("  SOC dept: {}", config.soc_dept_id);
    info!("═══════════════════════════════════════════");

    // Shared state between poller and HTTP server
    let shared = Arc::new(RwLock::new(
        AppState::new(".", config.dashboard_log_size),
    ));

    // Spawn dashboard HTTP server
    {
        let state  = shared.clone();
        let port   = config.dashboard_port;
        tokio::spawn(async move {
            if let Err(e) = dashboard::serve(state, port).await {
                error!("Dashboard server error: {}", e);
            }
        });
    }

    // Poller state
    let mut token_mgr  = TokenManager::new(
        &config.client_id,
        &config.client_secret,
        &config.refresh_token,
        &config.accounts_url,
    );
    let mut rr      = RoundRobin::load_or_default();
    let mut roster  = RosterManager::new(".");
    let     zoho    = ZohoClient::new(&config.desk_api_url(), &config.org_id);
    let     interval = Duration::from_secs(config.poll_interval_secs);

    // Main loop
    loop {
        let tick_start = Instant::now();

        // Check pause flag before running cycle
        let is_paused = shared.read().await.paused;
        if is_paused {
            // While paused, just sleep 1s and keep the countdown at 0
            {
                let mut s = shared.write().await;
                s.next_poll_in_secs = 0;
                s.status = "paused".to_string();
            }
            sleep(Duration::from_secs(1)).await;
            continue;
        }

        run_cycle(&config, &zoho, &mut token_mgr, &mut roster, &mut rr, &shared).await;

        // Countdown sleep: update shared state every second
        let elapsed = tick_start.elapsed();
        if elapsed < interval {
            let remaining = interval - elapsed;
            let mut slept = Duration::ZERO;
            let one_sec   = Duration::from_secs(1);
            while slept < remaining {
                sleep(one_sec).await;
                slept += one_sec;
                let secs_left = remaining.saturating_sub(slept).as_secs();
                shared.write().await.next_poll_in_secs = secs_left;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// One poll cycle
// ---------------------------------------------------------------------------

async fn run_cycle(
    config:    &Config,
    zoho:      &ZohoClient,
    token_mgr: &mut TokenManager,
    roster:    &mut RosterManager,
    rr:        &mut RoundRobin,
    shared:    &SharedState,
) {
    use chrono::Utc;
    use chrono_tz::Asia::Kolkata;

    let now   = Utc::now().with_timezone(&Kolkata);
    let month = now.format("%Y-%m").to_string();
    let day   = now.day();

    use chrono::Datelike;

    // 1. Get a valid access token
    let token = match token_mgr.get_valid_token().await {
        Ok(t)  => t,
        Err(e) => {
            error!("Token error: {}", e);
            let mut s = shared.write().await;
            s.status     = "error".to_string();
            s.last_error = Some(format!("Token error: {}", e));
            return;
        }
    };

    // 2. Determine shift and load engineers
    let shift_info = roster::current_shift_info(&now);
    let engineers  = match roster.get_engineers(&now, shift_info.kind) {
        Ok(e)  => e,
        Err(e) => {
            warn!("{}", e);
            let mut s = shared.write().await;
            s.status     = "error".to_string();
            s.last_error = Some(e.to_string());
            s.current_shift   = shift_info.display.clone();
            s.shift_starts_at = shift_info.starts_at.clone();
            s.shift_ends_at   = shift_info.ends_at.clone();
            return;
        }
    };

    // 3. Update dashboard: shift + roster metadata
    {
        let mut s = shared.write().await;
        s.update_shift(
            &shift_info.display,
            &shift_info.starts_at,
            &shift_info.ends_at,
            &engineers,
            day,
            &month,
        );
        s.next_month        = roster.next_month_key().unwrap_or("").to_string();
        s.next_roster_ready = roster.next_loaded();
        s.status            = "running".to_string();
        s.last_error        = None;
    }

    // 4. Reset round-robin if shift changed
    rr.maybe_reset(shift_info.kind, day, &month);

    // 5. Fetch unassigned tickets
    let tickets = match zoho.fetch_unassigned_tickets(&token, &config.soc_dept_id).await {
        Ok(t)  => t,
        Err(e) => {
            error!("Fetch tickets error: {}", e);
            let mut s = shared.write().await;
            s.last_error = Some(format!("Fetch error: {}", e));
            return;
        }
    };

    if tickets.is_empty() {
        shared.write().await.last_poll_at = Some(now.to_rfc3339());
        return;
    }

    // 6. Compute round-robin assignments
    let ticket_ids: Vec<String> = tickets.iter().map(|t| t.id.clone()).collect();
    let pairs = rr.assign(&ticket_ids, &engineers);

    if let Err(e) = rr.save() {
        error!("Failed to save round-robin state: {}", e);
    }

    // 7. Fire all PATCHes concurrently
    let results = zoho.assign_tickets_concurrent(&token, &pairs).await;

    // 8. Log results
    let time_str = now.format("%H:%M:%S").to_string();
    let mut entries: Vec<AssignmentEntry> = vec![];

    for (ticket_id, eng_id, result) in &results {
        // Find ticket metadata for display
        let ticket = tickets.iter().find(|t| &t.id == ticket_id);
        let ticket_number = ticket.map(|t| t.ticket_number.clone()).unwrap_or_default();
        let subject       = ticket.map(|t| t.subject.clone()).unwrap_or_default();

        match result {
            Ok(_) => {
                info!("✓  #{} → {}", ticket_number, eng_id);
                entries.push(AssignmentEntry {
                    ticket_id:     ticket_id.clone(),
                    ticket_number: ticket_number.clone(),
                    subject:       subject.clone(),
                    assignee_id:   eng_id.clone(),
                    at:            time_str.clone(),
                    success:       true,
                });
            }
            Err(e) => {
                error!("✗  #{} → {}: {}", ticket_number, eng_id, e);
                entries.push(AssignmentEntry {
                    ticket_id:     ticket_id.clone(),
                    ticket_number: ticket_number.clone(),
                    subject:       subject.clone(),
                    assignee_id:   eng_id.clone(),
                    at:            time_str.clone(),
                    success:       false,
                });
            }
        }
    }

    // 9. Update shared state
    {
        let mut s = shared.write().await;
        s.last_poll_at = Some(now.to_rfc3339());
        s.record_assignments(&entries);
    }
}
