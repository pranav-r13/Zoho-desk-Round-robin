/// auth.rs — OAuth2 token manager
/// Mirrors the refresh logic in deskApi.py:
///   POST {accounts_url}/oauth/v2/token
///   grant_type=refresh_token + client credentials
///
/// Tokens are cached in memory and refreshed automatically
/// when less than 5 minutes of TTL remain.

use anyhow::{anyhow, Result};
use reqwest::Client;
use serde::Deserialize;
use std::time::{Duration, Instant};

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
}

pub struct TokenManager {
    client:        Client,
    token_url:     String,
    client_id:     String,
    client_secret: String,
    refresh_token: String,

    cached_token:  Option<String>,
    expires_at:    Option<Instant>,
}

impl TokenManager {
    pub fn new(
        client_id:     &str,
        client_secret: &str,
        refresh_token: &str,
        accounts_url:  &str,
    ) -> Self {
        Self {
            client:        Client::new(),
            token_url:     format!("{}/oauth/v2/token", accounts_url),
            client_id:     client_id.to_string(),
            client_secret: client_secret.to_string(),
            refresh_token: refresh_token.to_string(),
            cached_token:  None,
            expires_at:    None,
        }
    }

    /// Returns a valid access token, refreshing if needed.
    pub async fn get_valid_token(&mut self) -> Result<String> {
        // Refresh if token is missing or expires within 5 minutes
        let needs_refresh = match &self.expires_at {
            Some(exp) => exp.saturating_duration_since(Instant::now()) < Duration::from_secs(300),
            None => true,
        };

        if needs_refresh {
            self.refresh().await?;
        }

        self.cached_token
            .clone()
            .ok_or_else(|| anyhow!("No access token available"))
    }

    async fn refresh(&mut self) -> Result<()> {
        tracing::debug!("Refreshing OAuth2 access token…");

        let resp = self
            .client
            .post(&self.token_url)
            .form(&[
                ("grant_type",    "refresh_token"),
                ("client_id",     &self.client_id),
                ("client_secret", &self.client_secret),
                ("refresh_token", &self.refresh_token),
            ])
            .send()
            .await
            .map_err(|e| anyhow!("Token request failed: {}", e))?
            .json::<TokenResponse>()
            .await
            .map_err(|e| anyhow!("Token parse failed: {}", e))?;

        if let Some(err) = resp.error {
            return Err(anyhow!(
                "Zoho token error: {}. Re-run init to generate a new refresh token.",
                err
            ));
        }

        let token = resp
            .access_token
            .ok_or_else(|| anyhow!("No access_token in response"))?;

        let ttl = resp.expires_in.unwrap_or(3600);
        tracing::info!("Access token refreshed (TTL: {}s)", ttl);

        self.cached_token = Some(token);
        self.expires_at   = Some(Instant::now() + Duration::from_secs(ttl));
        Ok(())
    }
}
