#!/usr/bin/env python3
"""
deskApi.py — Zoho Desk OAuth CLI Tool

Usage:
  python deskApi.py -refresh          Refresh and print a new access token
  python deskApi.py -revoke           Revoke the refresh token
  python deskApi.py -test             Test the current access token against Desk API
  python deskApi.py -init <CODE>      Bootstrap: exchange a grant code for tokens
                                      (one-time setup only)
"""

import argparse
import json
import os
import sys
import time
from pathlib import Path

import requests
from dotenv import load_dotenv

# ── Load .env ─────────────────────────────────────────────────────────────────

load_dotenv()

CLIENT_ID     = os.getenv("ZOHO_CLIENT_ID")
CLIENT_SECRET = os.getenv("ZOHO_CLIENT_SECRET")
REFRESH_TOKEN = os.getenv("ZOHO_REFRESH_TOKEN")
ACCOUNTS_URL  = os.getenv("ZOHO_ACCOUNTS_URL", "https://accounts.zoho.in")

TOKEN_ENDPOINT  = f"{ACCOUNTS_URL}/oauth/v2/token"
REVOKE_ENDPOINT = f"{ACCOUNTS_URL}/oauth/v2/token/revoke"
DESK_API_BASE   = ACCOUNTS_URL.replace("accounts.", "desk.") + "/api/v1"
ENV_FILE        = Path(".env")


# ── Validation ────────────────────────────────────────────────────────────────

def check_env(*keys):
    missing = [k for k in keys if not os.getenv(k)]
    if missing:
        sys.exit(f"[✗] Missing in .env: {', '.join(missing)}\n"
                 f"    Check your .env file.")


# ── .env writer (updates ZOHO_REFRESH_TOKEN in place) ────────────────────────

def update_env_value(key: str, value: str):
    """Update or append a key=value line in the .env file."""
    if not ENV_FILE.exists():
        ENV_FILE.write_text(f"{key}={value}\n")
        return

    lines = ENV_FILE.read_text().splitlines()
    found = False
    new_lines = []
    for line in lines:
        if line.startswith(f"{key}="):
            new_lines.append(f"{key}={value}")
            found = True
        else:
            new_lines.append(line)
    if not found:
        new_lines.append(f"{key}={value}")

    ENV_FILE.write_text("\n".join(new_lines) + "\n")


# ── Commands ──────────────────────────────────────────────────────────────────

def cmd_init(grant_code: str):
    """Exchange a one-time grant code → access token + refresh token."""
    check_env("ZOHO_CLIENT_ID", "ZOHO_CLIENT_SECRET")

    print(f"[→] Exchanging grant code for tokens ...")

    payload = {
        "grant_type":    "authorization_code",
        "client_id":     CLIENT_ID,
        "client_secret": CLIENT_SECRET,
        "code":          grant_code,
        "redirect_uri":  "https://www.zoho.com",
    }

    resp = requests.post(TOKEN_ENDPOINT, data=payload, timeout=15)
    resp.raise_for_status()
    data = resp.json()

    if "error" in data:
        sys.exit(f"[✗] Error from Zoho: {data['error']}")

    access_token  = data["access_token"]
    refresh_token = data["refresh_token"]
    expires_in    = data.get("expires_in", 3600)

    # Persist refresh token into .env
    update_env_value("ZOHO_REFRESH_TOKEN", refresh_token)

    print(f"[✓] Refresh token saved to .env")
    print(f"[✓] Access token (valid {expires_in}s):\n")
    print(access_token)


def cmd_refresh():
    """Use ZOHO_REFRESH_TOKEN from .env to get a fresh access token."""
    check_env("ZOHO_CLIENT_ID", "ZOHO_CLIENT_SECRET", "ZOHO_REFRESH_TOKEN")

    payload = {
        "grant_type":    "refresh_token",
        "client_id":     CLIENT_ID,
        "client_secret": CLIENT_SECRET,
        "refresh_token": REFRESH_TOKEN,
    }

    resp = requests.post(TOKEN_ENDPOINT, data=payload, timeout=15)
    resp.raise_for_status()
    data = resp.json()

    if "error" in data:
        sys.exit(f"[✗] Error from Zoho: {data['error']}\n"
                 "    Your refresh token may be revoked. Run: python deskApi.py -init <CODE>")

    access_token = data["access_token"]
    expires_in   = data.get("expires_in", 3600)

    print(f"[✓] New access token (valid for {expires_in}s):\n")
    print(access_token)


def cmd_revoke():
    """Revoke the refresh token stored in .env."""
    check_env("ZOHO_REFRESH_TOKEN")

    print(f"[→] Revoking refresh token ...")

    resp = requests.post(
        REVOKE_ENDPOINT,
        params={"token": REFRESH_TOKEN},
        timeout=15,
    )

    if resp.status_code == 200:
        # Blank out the refresh token in .env
        update_env_value("ZOHO_REFRESH_TOKEN", "")
        print("[✓] Refresh token revoked successfully.")
        print("[!] ZOHO_REFRESH_TOKEN cleared in .env")
        print("    Run -init <CODE> to bootstrap a new one.")
    else:
        sys.exit(f"[✗] Revoke failed — HTTP {resp.status_code}: {resp.text}")


def cmd_test():
    """Fetch a fresh access token and hit /myProfile to verify it works."""
    check_env("ZOHO_CLIENT_ID", "ZOHO_CLIENT_SECRET", "ZOHO_REFRESH_TOKEN")

    # Get a fresh token first
    payload = {
        "grant_type":    "refresh_token",
        "client_id":     CLIENT_ID,
        "client_secret": CLIENT_SECRET,
        "refresh_token": REFRESH_TOKEN,
    }
    resp = requests.post(TOKEN_ENDPOINT, data=payload, timeout=15)
    resp.raise_for_status()
    data = resp.json()

    if "error" in data:
        sys.exit(f"[✗] Could not get access token: {data['error']}")

    token = data["access_token"]

    # Hit Zoho Desk API
    url     = f"{DESK_API_BASE}/myProfile"
    headers = {"Authorization": f"Zoho-oauthtoken {token}"}

    print(f"[→] Testing token against {url} ...")
    r = requests.get(url, headers=headers, timeout=10)

    if r.status_code == 200:
        profile = r.json()
        print(f"[✓] Token is valid!")
        print(f"    Name  : {profile.get('fullName')}")
        print(f"    Email : {profile.get('emailId')}")
        print(f"    Role  : {profile.get('roleDetails', {}).get('name', 'N/A')}")
    else:
        print(f"[✗] HTTP {r.status_code}: {r.text[:300]}")


# ── CLI entry point ───────────────────────────────────────────────────────────

def main():
    parser = argparse.ArgumentParser(
        prog="deskApi.py",
        description="Zoho Desk OAuth CLI Tool",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__,
    )

    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("-refresh", action="store_true",
                       help="Get a new access token using the stored refresh token")
    group.add_argument("-revoke",  action="store_true",
                       help="Revoke the stored refresh token")
    group.add_argument("-test",    action="store_true",
                       help="Test the token against Zoho Desk API (/myProfile)")
    group.add_argument("-init",    metavar="GRANT_CODE",
                       help="Bootstrap: exchange a one-time grant code for tokens")

    args = parser.parse_args()

    if args.refresh:
        cmd_refresh()
    elif args.revoke:
        cmd_revoke()
    elif args.test:
        cmd_test()
    elif args.init:
        cmd_init(args.init)


if __name__ == "__main__":
    main()