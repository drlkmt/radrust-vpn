use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::protocol::MAX_NETWORK_NAME_CHARS;
use crate::util::{hex_decode, sanitize_name};

pub const INVITE_PREFIX: &str = "rrv1.";
pub const INVITE_FORMAT_VERSION: u8 = 1;

/// Bearer invite. It contains everything a new peer needs: the hub endpoint,
/// the exact certificate to pin, the network id and the random network key.
/// Treat it like a password.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Invite {
    pub version: u8,
    pub network_name: String,
    pub network_id: String,
    pub network_key: String,
    pub hub_endpoint: String,
    pub hub_cert_der: String,
}

impl Invite {
    pub fn encode(&self) -> Result<String> {
        self.validate()?;
        let json = serde_json::to_vec(self)?;
        Ok(format!("{INVITE_PREFIX}{}", URL_SAFE_NO_PAD.encode(json)))
    }

    pub fn decode(token: &str) -> Result<Self> {
        let trimmed = token.trim();
        let some = trimmed
            .strip_prefix(INVITE_PREFIX)
            .context("invite must start with rrv1.")?;
        let bytes = URL_SAFE_NO_PAD
            .decode(some)
            .context("invite is not valid base64url")?;
        let invite: Self = serde_json::from_slice(&bytes).context("invite JSON is invalid")?;
        invite.validate()?;
        Ok(invite)
    }

    pub fn validate(&self) -> Result<()> {
        if self.version != INVITE_FORMAT_VERSION {
            bail!("unsupported invite version: {}", self.version);
        }
        if sanitize_name(&self.network_name, MAX_NETWORK_NAME_CHARS).is_empty() {
            bail!("network name is empty");
        }
        if self.network_name.chars().count() > MAX_NETWORK_NAME_CHARS {
            bail!("network name is too long");
        }
        let id = hex_decode(&self.network_id).map_err(anyhow::Error::msg)?;
        if id.len() != 16 {
            bail!("network id must be 16 bytes");
        }
        let key = hex_decode(&self.network_key).map_err(anyhow::Error::msg)?;
        if key.len() != 32 {
            bail!("network key must be 32 bytes");
        }
        let cert = URL_SAFE_NO_PAD
            .decode(&self.hub_cert_der)
            .context("hub certificate is not valid base64url")?;
        if cert.len() < 100 || cert.len() > 16 * 1024 {
            bail!("hub certificate has an unexpected size");
        }
        if !self.hub_endpoint.contains(':') || self.hub_endpoint.len() > 300 {
            bail!("hub endpoint must be host:port");
        }
        if self
            .hub_endpoint
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
        {
            bail!("hub endpoint contains invalid characters");
        }
        Ok(())
    }

    pub fn network_id_bytes(&self) -> Result<[u8; 16]> {
        let raw = hex_decode(&self.network_id).map_err(anyhow::Error::msg)?;
        raw.try_into()
            .map_err(|_| anyhow::anyhow!("network id must be 16 bytes"))
    }

    pub fn network_key_bytes(&self) -> Result<[u8; 32]> {
        let raw = hex_decode(&self.network_key).map_err(anyhow::Error::msg)?;
        raw.try_into()
            .map_err(|_| anyhow::anyhow!("network key must be 32 bytes"))
    }

    pub fn certificate_bytes(&self) -> Result<Vec<u8>> {
        URL_SAFE_NO_PAD
            .decode(&self.hub_cert_der)
            .context("invalid hub certificate")
    }

    pub fn short_id(&self) -> String {
        self.network_id.chars().take(8).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::{hex_encode, random_bytes};

    fn sample() -> Invite {
        Invite {
            version: 1,
            network_name: "Домашняя сеть".into(),
            network_id: hex_encode(&random_bytes::<16>()),
            network_key: hex_encode(&random_bytes::<32>()),
            hub_endpoint: "127.0.0.1:42801".into(),
            hub_cert_der: URL_SAFE_NO_PAD.encode(vec![7u8; 400]),
        }
    }

    #[test]
    fn invite_round_trip_and_tamper_detection() {
        let inv = sample();
        let token = inv.encode().unwrap();
        assert!(token.starts_with("rrv1."));
        assert_eq!(Invite::decode(&token).unwrap(), inv);
        let mut broken = token.clone();
        broken.push('!');
        assert!(Invite::decode(&broken).is_err());
        let mut bad = inv;
        bad.network_key = "00".into();
        assert!(bad.encode().is_err());
        assert!(Invite::decode("rrv2.abc").is_err());
        assert!(!token.contains("Домашняя"));
    }
}
