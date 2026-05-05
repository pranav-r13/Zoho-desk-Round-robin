# SOC Ticket Auto-Assignment

Automated round-robin ticket assignment for Zoho Desk, built in Rust.  
Polls for unassigned tickets every 30 seconds and assigns them to on-shift engineers based on a monthly CSV roster.  
Includes a live SOC dashboard at `http://localhost:9999`.

---

## Prerequisites

- [Rust](https://rustup.rs/) (stable, 1.75+)
- A Zoho Desk account with API access
- A registered Zoho API client (Self Client) at https://api-console.zoho.in

---

## First-Time Setup

### 1. Configure OAuth2

Use the included `deskApi.py` to bootstrap your tokens (one-time only):

```bash
pip install requests python-dotenv

# Copy and fill in the .env file
cp .env.sample .env
# Edit .env: add ZOHO_CLIENT_ID and ZOHO_CLIENT_SECRET

# Go to https://api-console.zoho.in → Self Client
# Generate a grant code with scope: Desk.tickets.ALL,Desk.basic.READ
python deskApi.py -init <YOUR_GRANT_CODE>

# Verify it works
python deskApi.py -test
```

Your `.env` will now have `ZOHO_REFRESH_TOKEN` filled in automatically.

### 2. Fill in remaining .env values

```env
ZOHO_ORG_ID=          # Admin → Developer Space → copy Org ID
ZOHO_SOC_DEPT_ID=     # Admin → Departments → click SOC dept → ID from URL
```

### 3. Create your first roster

Name the file `roster_YYYY-MM.csv` and drop it in the same folder as the binary:

```csv
day,morning,afternoon,night
1,1234567890001/1234567890002,1234567890003,1234567890004
2,1234567890001,1234567890002/1234567890003,1234567890004
...
31,1234567890001,1234567890002,1234567890003
```

- **Column headers** must be exactly: `day`, `morning`, `afternoon`, `night`
- **Engineer IDs** are Zoho agent IDs (not names) — find them in Admin → Agents
- **Multiple engineers** per cell: separate with `/` (e.g. `ENG001/ENG002`)
- **Empty cell**: leave blank — no one assigned to that shift that day

### 4. Build and run

```bash
cargo build --release
./target/release/ticket-assignment
```

Open `http://localhost:9999` in your browser.

---

## Shift Schedule

| Shift     | Official Hours | Ticket Assignment Window |
|-----------|---------------|--------------------------|
| Morning   | 06:00–14:30   | 06:00 → 14:00 IST        |
| Afternoon | 14:00–22:30   | 14:00 → 22:00 IST        |
| Night     | 22:00–06:30   | 22:00 → 06:00 IST        |

**Overlap rule:** Incoming shift takes over at the boundary (14:00, 22:00, 06:00).  
**Round-robin resets** at every shift change.  
**Night shift crosses midnight** — the roster looks up the *previous* day for engineers working 00:00–06:00.

---

## Dashboard (`http://localhost:9999`)

| Tab | What it shows |
|-----|--------------|
| 📡 Live Feed | Real-time ticket assignments, engineer workload bars, CSV export |
| 📅 Shift Roster | Full monthly table with day/shift highlighting, month navigation |
| ⬆ Upload Roster | Drag-and-drop CSV upload for next month, format guide, status cards |
| 📊 Stats | Per-engineer daily breakdown, average tickets per engineer |
| ⚙ System | Poller health, shift window, token status, last error |

**Start/Stop button** (top-right): pauses the assignment poller without stopping the process. Safe to use during shift handovers or incident investigations.

---

## Monthly Roster Handover

On the last day of each month, the service logs a warning if the next month's roster is not found:

```
⚠ Next month's roster not found. Drop roster_YYYY-MM.csv before midnight.
```

Two ways to provide it:
1. **Drop the file** named `roster_YYYY-MM.csv` in the app folder — picked up automatically on next poll
2. **Upload via dashboard** → Upload Roster tab → drag-and-drop → confirm

---

## Configuration (.env)

| Variable | Required | Default | Description |
|----------|----------|---------|-------------|
| `ZOHO_CLIENT_ID` | ✓ | — | OAuth2 client ID |
| `ZOHO_CLIENT_SECRET` | ✓ | — | OAuth2 client secret |
| `ZOHO_REFRESH_TOKEN` | ✓ | — | Long-lived refresh token |
| `ZOHO_ACCOUNTS_URL` | — | `https://accounts.zoho.in` | Region URL |
| `ZOHO_ORG_ID` | ✓ | — | Zoho Desk org ID |
| `ZOHO_SOC_DEPT_ID` | ✓ | — | SOC department ID |
| `POLL_INTERVAL_SECS` | — | `30` | Polling frequency |
| `DASHBOARD_PORT` | — | `9999` | Dashboard HTTP port |
| `DASHBOARD_LOG_SIZE` | — | `200` | Max assignments in live feed |

---

## Project Structure

```
ticket-assignment/
├── Cargo.toml              Rust manifest + dependencies
├── .env                    Secrets (never commit)
├── .env.sample             Template — copy to .env
├── .gitignore
├── deskApi.py              OAuth2 bootstrap tool (one-time setup)
├── roster_YYYY-MM.csv      Monthly shift roster (one per month)
├── state.json              Auto-managed round-robin pointer
├── README.md
├── instructions.md         Session context for AI-assisted development
└── src/
    ├── main.rs             Polling loop + orchestration
    ├── auth.rs             OAuth2 token manager (auto-refresh)
    ├── roster.rs           CSV parser, shift window logic, IST timezone
    ├── assignment.rs       Round-robin with persistent state.json
    ├── zoho_api.rs         Zoho Desk API (fetch tickets + concurrent PATCH)
    ├── dashboard.rs        Axum HTTP server (REST API + static HTML)
    └── dashboard.html      SOC console UI (5 tabs, embedded in binary)
```

---

## API Reference (internal)

| Method | Path | Description |
|--------|------|-------------|
| `GET` | `/` | Dashboard HTML |
| `GET` | `/api/state` | Live state JSON (polled every 5s) |
| `POST` | `/api/control` | `{"action":"start"\|"stop"}` — pause/resume poller |
| `GET` | `/api/roster?month=YYYY-MM` | Roster for a given month |
| `POST` | `/api/roster/upload` | `{"month":"YYYY-MM","content":"<csv>"}` |
| `GET` | `/api/roster/status` | Which months have roster files on disk |
