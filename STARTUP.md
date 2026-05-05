# Startup Guide — SOC Ticket Auto-Assignment

Step-by-step: from a fresh machine to a running tmux session.

---

## Prerequisites

Install these once on the machine that will run the service.

### Rust
```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
source "$HOME/.cargo/env"
rustc --version   # should print stable version
```

### Python (for one-time token setup only)
```bash
pip install requests python-dotenv
```

### tmux (if not already installed)
```bash
# Ubuntu / Debian
sudo apt install tmux

# macOS
brew install tmux
```

---

## Step 1 — Configure your .env

Copy the sample and fill in your credentials:

```bash
cd /path/to/ticket-assignment
cp .env.sample .env
nano .env        # or use any editor
```

Fill in these four values — everything else has a working default:

```env
ZOHO_CLIENT_ID=        # from api-console.zoho.in → Self Client
ZOHO_CLIENT_SECRET=    # same place
ZOHO_ORG_ID=           # Zoho Desk Admin → Developer Space → Org ID
ZOHO_SOC_DEPT_ID=      # Admin → Departments → click SOC dept → ID in URL
```

Leave `ZOHO_REFRESH_TOKEN` blank for now — Step 2 fills it.

---

## Step 2 — Bootstrap the OAuth2 token (one time only)

**2a.** Go to https://api-console.zoho.in → Self Client  
**2b.** Generate a grant code with this scope:
```
Desk.tickets.ALL,Desk.basic.READ
```
Set expiry to **10 minutes** — you just need it long enough to run the next command.

**2c.** Exchange it for a refresh token:
```bash
python deskApi.py -init <PASTE_GRANT_CODE_HERE>
```

This writes `ZOHO_REFRESH_TOKEN` into your `.env` automatically.

**2d.** Verify it works:
```bash
python deskApi.py -test
# Should print: [✓] Token is valid! Name: ... Email: ...
```

You never need to do this again — the Rust service refreshes the token automatically every hour.

---

## Step 3 — Add your roster CSV

Create a file named `roster_YYYY-MM.csv` for the current month (e.g. `roster_2025-06.csv`) in the same folder:

```csv
day,morning,afternoon,night
1,1234567890001/1234567890002,1234567890003,1234567890004
2,1234567890001,1234567890002/1234567890003,1234567890004
...
31,1234567890001,1234567890002,1234567890003
```

Use the actual **Zoho agent IDs** — not names.  
Find them in Zoho Desk: Admin → Agents → click an agent → ID is in the URL.

---

## Step 4 — Build the binary

```bash
cargo build --release
```

First build downloads dependencies and compiles — takes 2–3 minutes.  
Subsequent builds are much faster.

The binary lands at:
```
./target/release/ticket-assignment
```

---

## Step 5 — Run in tmux

### Start a named tmux session
```bash
tmux new-session -s soc-assignment
```

### Inside the tmux session, start the service
```bash
cd /path/to/ticket-assignment
./target/release/ticket-assignment
```

You'll see startup logs like:
```
═══════════════════════════════════════════
  SOC Ticket Auto-Assignment Service
  Dashboard → http://localhost:9999
  Poll interval: 30s
  SOC dept: <your dept id>
═══════════════════════════════════════════
```

### Detach from tmux (leave it running in background)
```
Ctrl + B, then D
```

The service keeps running. You can now close your terminal entirely.

---

## Day-to-Day tmux Commands

| What | Command |
|------|---------|
| Detach (leave running) | `Ctrl+B` then `D` |
| Re-attach to session | `tmux attach -t soc-assignment` |
| See all sessions | `tmux ls` |
| Kill the service | Re-attach, then `Ctrl+C` |
| Kill session entirely | `tmux kill-session -t soc-assignment` |

---

## Checking the Dashboard

Once running, open in any browser on the same machine:
```
http://localhost:9999
```

To access from another machine on the same network:
```
http://<server-ip>:9999
```

---

## Monthly Roster Update

At the start of each month (or end of previous month), provide next month's CSV.

**Option A — Drop the file manually:**
```bash
# SSH into the server and drop the file next to the binary
cp /your/path/roster_2025-07.csv /path/to/ticket-assignment/roster_2025-07.csv
```
Picked up automatically on the next poll cycle. No restart needed.

**Option B — Upload via dashboard:**
1. Open `http://localhost:9999`
2. Go to **⬆ Upload Roster** tab
3. Drag and drop the CSV file
4. Confirm the target month and click **Upload Roster**

---

## Restarting After a Reboot

```bash
tmux new-session -s soc-assignment
cd /path/to/ticket-assignment
./target/release/ticket-assignment
# Ctrl+B, D to detach
```

No recompilation needed — the binary is already built.

---

## Troubleshooting

**Token error on startup:**
```bash
python deskApi.py -test
# If it fails, re-run: python deskApi.py -init <NEW_GRANT_CODE>
```

**"Roster file not found" in logs:**
- Check the filename matches `roster_YYYY-MM.csv` exactly
- Make sure it's in the same folder as the binary, not inside `src/`

**Dashboard not loading:**
- Confirm the process is running: `tmux attach -t soc-assignment`
- Check `DASHBOARD_PORT=9999` is set in `.env`
- If the port is in use, change it in `.env` and rebuild is NOT needed — just restart

**Tickets not being assigned:**
- Check System tab on dashboard for last error
- Verify `ZOHO_SOC_DEPT_ID` is correct
- Confirm tickets are actually `Open` and have no assignee in Zoho Desk
