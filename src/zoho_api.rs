/// zoho_api.rs — Zoho Desk REST API client
///
/// Endpoints used:
///   GET  /tickets          → list unassigned open tickets in the SOC dept
///   PATCH /tickets/{id}    → assign a ticket to an engineer
///
/// All PATCH calls are fired concurrently via tokio::join_all.

use anyhow::{anyhow, Result};
use futures::future::join_all;
use reqwest::Client;
use serde::Deserialize;

// ---------------------------------------------------------------------------
// Response types
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct TicketListResponse {
    data: Vec<TicketItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TicketItem {
    pub id:            String,
    #[serde(default)]
    pub ticket_number: String,
    #[serde(default)]
    pub subject:       String,
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct ZohoClient {
    client:   Client,
    api_base: String,
    org_id:   String,
}

impl ZohoClient {
    pub fn new(api_base: &str, org_id: &str) -> Self {
        Self {
            client:   Client::new(),
            api_base: api_base.to_string(),
            org_id:   org_id.to_string(),
        }
    }

    // -----------------------------------------------------------------------
    // Fetch unassigned open tickets
    // -----------------------------------------------------------------------

    pub async fn fetch_unassigned_tickets(
        &self,
        token:   &str,
        dept_id: &str,
    ) -> Result<Vec<TicketItem>> {
        let url = format!("{}/tickets", self.api_base);

        let resp = self
            .client
            .get(&url)
            .header("Authorization", format!("Zoho-oauthtoken {}", token))
            .header("orgId", &self.org_id)
            // Zoho Desk filter: unassigned open tickets in the given department
            .query(&[
                ("departmentId", dept_id),
                ("assignee",     "none"),   // unassigned only
                ("status",       "Open"),
                ("limit",        "100"),
            ])
            .send()
            .await
            .map_err(|e| anyhow!("Fetch tickets request failed: {}", e))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(anyhow!("Fetch tickets HTTP {}: {}", status, &body[..body.len().min(300)]));
        }

        let data: TicketListResponse = resp
            .json()
            .await
            .map_err(|e| anyhow!("Ticket list parse error: {}", e))?;

        if !data.data.is_empty() {
            tracing::info!(
                "Found {} unassigned ticket(s) in dept {}",
                data.data.len(),
                dept_id
            );
        }

        Ok(data.data)
    }

    // -----------------------------------------------------------------------
    // Assign tickets concurrently
    // -----------------------------------------------------------------------

    /// Fires one PATCH per (ticket_id, engineer_id) pair, all concurrently.
    /// Returns (ticket_id, engineer_id, Result<()>) for each.
    pub async fn assign_tickets_concurrent(
        &self,
        token:       &str,
        assignments: &[(String, String)],
    ) -> Vec<(String, String, Result<()>)> {
        let token_str = token.to_string();

        let futures: Vec<_> = assignments
            .iter()
            .map(|(ticket_id, eng_id)| {
                let client    = self.client.clone();
                let url       = format!("{}/tickets/{}", self.api_base, ticket_id);
                let org_id    = self.org_id.clone();
                let token     = token_str.clone();
                let ticket_id = ticket_id.clone();
                let eng_id    = eng_id.clone();

                async move {
                    let body = serde_json::json!({ "assigneeId": eng_id });

                    let result = client
                        .patch(&url)
                        .header("Authorization", format!("Zoho-oauthtoken {}", token))
                        .header("orgId", org_id)
                        .json(&body)
                        .send()
                        .await
                        .map_err(|e| anyhow!("PATCH request failed: {}", e))
                        .and_then(|resp| {
                            if resp.status().is_success() {
                                Ok(())
                            } else {
                                Err(anyhow!("HTTP {}", resp.status()))
                            }
                        });

                    (ticket_id, eng_id, result)
                }
            })
            .collect();

        join_all(futures).await
    }
}
