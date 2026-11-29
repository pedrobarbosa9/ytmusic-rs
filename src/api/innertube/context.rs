//! Contexto do cliente `WEB_REMIX` enviado em todo request InnerTube.

use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CLIENT_NAME: &str = "WEB_REMIX";
/// ID numérico do WEB_REMIX (header `X-Youtube-Client-Name`).
pub const CLIENT_ID: &str = "67";

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// Lido do `ytcfg` da página (`INNERTUBE_CLIENT_VERSION`); fallback por data.
    pub client_version: String,
    pub visitor_data: Option<String>,
    /// Caminho do player JS (`jsUrl`), de onde sai o `signatureTimestamp`.
    pub player_js: Option<String>,
    pub hl: String,
    pub gl: String,
}

impl ClientConfig {
    pub fn new(hl: &str, gl: &str) -> Self {
        Self { client_version: fallback_client_version(), visitor_data: None, player_js: None, hl: hl.into(), gl: gl.into() }
    }

    pub fn context_json(&self) -> Value {
        let mut client = json!({
            "clientName": CLIENT_NAME,
            "clientVersion": self.client_version,
            "hl": self.hl,
            "gl": self.gl,
            "platform": "DESKTOP",
            "userInterfaceTheme": "USER_INTERFACE_THEME_DARK",
        });
        if let Some(vd) = &self.visitor_data {
            client["visitorData"] = Value::String(vd.clone());
        }
        json!({ "client": client, "user": { "lockedSafetyMode": false } })
    }
}

/// Mesmo esquema do ytmusicapi: `1.YYYYMMDD.01.00` (data UTC de ontem, para não
/// "adiantar" uma versão que o servidor ainda não conhece).
pub fn fallback_client_version() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let days = (secs / 86_400).saturating_sub(1) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("1.{y:04}{m:02}{d:02}.01.00")
}

/// Algoritmo de Howard Hinnant (dias desde 1970-01-01 -> data civil).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_000), (2024, 10, 4));
    }
}
