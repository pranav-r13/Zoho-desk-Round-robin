# Session Context — SOC Ticket Auto-Assignment

This file carries forward full context from the original design session so a new Claude instance can continue development without losing any decisions.

---

## What This Project Does

Automated round-robin ticket assignment for a Security Operations Centre (SOC) team using Zoho Desk.

Every 30 seconds:
1. Refreshes OAuth2 access token if needed
2. Determines the current shift based on IST time
3. Loads the monthly CSV roster to find which engineers are on that shift
4. Fetches all unassigned Open tickets from the SOC department via Zoho Desk API
5. Assigns each ticket to the next engineer in round-robin order
6. Fires all PATCH requests concurrently (parallel, not serial)
7. Persists round-robin state to `state.json`
8. Serves a live dashboard at `http://localhost:9999`

---

## Shift Logic (CRITICAL — do not change without confirming with user)

Three shifts in IST (Asia/Kolkata):

| Shift     | Official window | **Effective assignment window** |
|-----------|----------------|----------------------------------|
| Morning   | 06:00–14:30    | **06:00–14:00**                 |
| Afternoon | 14:00–22:30    | **14:00–22:00**                 |
| Night     | 22:00–06:30    | **22:00–06:00**                 |

**Overlap rule:** There is a 30-minute overlap between shifts. The **incoming shift wins** — it starts assigning at the boundary (14:00, 22:00, 06:00 sharp). The outgoing shift gets no new tickets from that point.

**Night shift midnight crossing:** When current time is 00:00–05:59, the code looks up the **previous calendar day's** night shift engineers in the roster. This is implemented in `roster.rs → get_engineers()`.

**Round-robin resets** at every shift/day/month change. State is persisted to `state.json`.

---

## CSV Roster Format

File naming: `roster_YYYY-MM.csv` (e.g. `roster_2025-06.csv`)  
Location: same directory as the binary.

```csv
day,morning,afternoon,night
1,AGENT_ID_1/AGENT_ID_2,AGENT_ID_3,AGENT_ID_4
2,AGENT_ID_1,AGENT_ID_2/AGENT_ID_3,AGENT_ID_4
...
31,AGENT_ID_1,AGENT_ID_2,AGENT_ID_3
```

- Engineer IDs are **Zoho agent IDs** (numeric strings from Zoho Desk)
- Multiple engineers per cell: separated by `/`
- Empty cell: no one on that shift that day
- The SOC lead provides this CSV; upload via the dashboard or drop the file manually

---

## Authentication

Uses Zoho OAuth2 with refresh token flow — **identical logic to `deskApi.py`**.

- Token endpoint: `{ZOHO_ACCOUNTS_URL}/oauth/v2/token`
- Desk API base: `{ZOHO_ACCOUNTS_URL}` with `accounts.` replaced by `desk.` + `/api/v1`
  - e.g. `https://accounts.zoho.in` → `https://desk.zoho.in/api/v1`
- Access tokens are cached in memory, refreshed when <5 min TTL remains
- `deskApi.py -init <GRANT_CODE>` is a one-time bootstrap to get the first refresh token

**Header format for all Zoho Desk API calls:**
```
Authorization: Zoho-oauthtoken <access_token>
orgId: <ZOHO_ORG_ID>
```

---

## Zoho Desk API Calls Used

### Fetch unassigned tickets
```
GET /api/v1/tickets
  ?departmentId=<ZOHO_SOC_DEPT_ID>
  &assignee=none
  &status=Open
  &limit=100
```
Returns JSON with `data: [{id, ticketNumber, subject, ...}]`

### Assign a ticket
```
PATCH /api/v1/tickets/{ticketId}
Content-Type: application/json
{"assigneeId": "<agent_id>"}
```

**Note:** If `assignee=none` doesn't work in the user's Zoho region/plan, try without it and filter `assigneeId == null` client-side in `zoho_api.rs → fetch_unassigned_tickets()`.

---

## File-by-File Summary

### `src/main.rs`
- Loads config from `.env`
- Spawns dashboard HTTP server (tokio task)
- Runs main polling loop
- Checks `AppState.paused` flag — skips cycle if paused
- Calls `run_cycle()` which orchestrates one full poll

### `src/auth.rs`
- `TokenManager` struct: holds credentials + cached token + expiry `Instant`
- `get_valid_token()`: returns cached token or refreshes if <5 min remaining
- `refresh()`: POSTs to Zoho token endpoint, caches result

### `src/roster.rs`
- `ShiftKind` enum: Morning / Afternoon / Night
- `current_shift_info(now)`: returns which shift is active + start/end strings
- `parse_csv_content(str)`: parses CSV content → `DayRoster` (HashMap<u32, [Vec<String>; 3]>)
- `RosterManager`: loads `roster_YYYY-MM.csv` from disk, caches in memory, reloads on month change, pre-loads next month, handles night shift midnight crossing

### `src/assignment.rs`
- `RoundRobin` struct serialized to/from `state.json`
- `maybe_reset()`: resets `rr_index` to 0 when shift/day/month changes
- `assign(tickets, engineers)`: returns `Vec<(ticket_id, engineer_id)>` in RR order

### `src/zoho_api.rs`
- `ZohoClient`: wraps `reqwest::Client`
- `fetch_unassigned_tickets()`: single GET, returns `Vec<TicketItem>`
- `assign_tickets_concurrent()`: fires all PATCHes via `futures::join_all`, returns results per ticket

### `src/dashboard.rs`
- `AppState`: the shared state struct (wrapped in `Arc<RwLock<>>`)
  - includes `paused: bool` for start/stop control
  - `update_shift()`: handles shift change → resets engineer counts
  - `record_assignments()`: updates live feed + engineer counters
- Axum routes: `/`, `/api/state`, `/api/control`, `/api/roster`, `/api/roster/upload`, `/api/roster/status`
- `api_control()`: sets `AppState.paused` true/false
- HTML is embedded at compile time via `include_str!("dashboard.html")`

### `src/dashboard.html`
Single-file HTML/CSS/JS dashboard, 5 tabs:
1. **Live Feed** — assignment log, engineer bars, CSV export button
2. **Shift Roster** — monthly table, prev/next month navigation
3. **Upload Roster** — drag-and-drop CSV, month selector, preview, POST to `/api/roster/upload`
4. **Stats** — per-engineer daily totals, averages
5. **System** — health info, last error, shift window, roster load status

**Start/Stop button** in top bar: POSTs to `/api/control` with `{action: "start"|"stop"}`.  
Frontend polls `/api/state` every 5 seconds. Local 1-second countdown ticker between polls.

---

## Key Design Decisions Made

1. **Only unassigned tickets** (`assignee=none`) — never re-assigns or touches existing assignments
2. **Round-robin resets per shift** — each shift starts fresh at engineer index 0
3. **Incoming shift wins overlap** — at 14:00, 22:00, 06:00 exactly, the new shift takes over
4. **Concurrent PATCHes** — all assignments in a single poll cycle are fired simultaneously via `join_all`
5. **TLS**: using `rustls-tls` (pure Rust, no OpenSSL dependency) — works on Windows/Linux/Mac
6. **State file** (`state.json`) survives restarts — round-robin pointer is preserved
7. **CSV on disk** — roster files live next to the binary; upload handler writes to disk + immediately reflects in dashboard
8. **Single binary** — HTML embedded via `include_str!`, no separate web server needed
9. **IST timezone** — `chrono-tz` with `Asia::Kolkata` used throughout
10. **Dashboard port**: 9999 (user-specified)

---

## Known TODOs / Possible Extensions

- [ ] **Pagination**: current fetch is limited to 100 tickets per poll. If backlog > 100, add `from` offset pagination in `zoho_api.rs`
- [ ] **Ticket subject display**: `ticketNumber` and `subject` are fetched but Zoho may return them with different field names depending on API version — verify in live test
- [ ] **Zoho `assignee=none` filter**: confirm this query param works on their Zoho instance (India region). Alternative: fetch all open tickets and filter `assigneeId == null` client-side
- [ ] **Agent name lookup**: currently only agent IDs are shown. Could add `GET /api/v1/agents` at startup to build an ID→name map
- [ ] **Email/Slack notifications**: notify engineer when a ticket is assigned
- [ ] **Manual assignment override** in dashboard (button per ticket to re-assign)
- [ ] **Per-shift stats persistence** across restarts (currently resets on process restart)

---

## Environment Variables

```env
ZOHO_CLIENT_ID=        # OAuth2 client ID from api-console.zoho.in
ZOHO_CLIENT_SECRET=    # OAuth2 client secret
ZOHO_REFRESH_TOKEN=    # Long-lived token (set by deskApi.py -init)
ZOHO_ACCOUNTS_URL=     # https://accounts.zoho.in (India region)
ZOHO_ORG_ID=           # Zoho Desk org ID
ZOHO_SOC_DEPT_ID=      # SOC department ID (to be provided by user)
POLL_INTERVAL_SECS=30  # Default: 30
DASHBOARD_PORT=9999    # Default: 9999
DASHBOARD_LOG_SIZE=200 # Default: 200
```

---

## Build & Run

```bash
cargo build --release
./target/release/ticket-assignment
# Dashboard: http://localhost:9999
```

First-time Zoho token setup:
```bash
pip install requests python-dotenv
python deskApi.py -init <GRANT_CODE>   # one-time
python deskApi.py -test                # verify
```

---

## User Context

- Company: SNS Innovation (support portal: support.snsin.com)
- Region: India (Zoho IN — accounts.zoho.in / desk.zoho.in)
- SOC team has 3 shifts, engineers assigned monthly by SOC lead via CSV
- Dashboard is intended for the SOC lead to monitor assignments
- The `ZOHO_SOC_DEPT_ID` was not provided yet — user will supply it when doing live testing
- The `ZOHO_ORG_ID` was not provided yet — same

---

## What Has NOT Been Done Yet

- Live test against real Zoho Desk API (pending `ZOHO_SOC_DEPT_ID` from user)
- Confirmed `assignee=none` works in their API version
- Confirmed `ticketNumber` and `subject` field names in their API response
- Deployed as a Windows service / systemd unit (not requested yet)
