use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Ett endepunkt som skal sjekkes.
#[derive(Debug, Clone, Deserialize)]
pub struct Target {
    pub url: String,
    pub expected: u16,
}

/// Hva som skjedde da vi sjekket endepunktet.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// Forventet statuskode, innen svartidsgrensen.
    Healthy { code: u16 },
    /// Forventet statuskode, men for tregt.
    Degraded { code: u16 },
    /// Fikk svar, men med feil statuskode.
    Unhealthy { code: u16, expected: u16 },
    /// Fikk ikke noe HTTP-svar.
    Unreachable { error: ProbeError },
}

impl Outcome {
    /// Brukes til exit-kode: `Degraded` regnes som oppe.
    pub fn is_failure(&self) -> bool {
        matches!(self, Outcome::Unhealthy { .. } | Outcome::Unreachable { .. })
    }
}

/// Feil der vi ikke fikk noe HTTP-svar.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum ProbeError {
    Timeout,
    /// DNS, TLS eller avvist tilkobling.
    Connect(String),
    Other(String),
}

/// Ett omdirigeringssteg som ble fulgt.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Redirect {
    pub from: String,
    pub code: u16,
    pub to: String,
}

/// Resultatet av én sjekk.
#[derive(Debug, Clone, Serialize)]
pub struct CheckResult {
    pub url: String,
    #[serde(flatten)]
    pub outcome: Outcome,
    /// Total tid for hele kjeden, inkludert eventuelle omdirigeringer.
    pub latency_ms: u64,
    pub checked_at_unix_ms: u64,
    /// Omdirigeringer som ble fulgt, i rekkefølge. Utelates fra JSON når tom.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub redirects: Vec<Redirect>,
}

/// Ren funksjon uten I/O, enkel å teste.
pub fn classify(code: u16, expected: u16, latency: Duration, slow_after: Duration) -> Outcome {
    if code != expected {
        Outcome::Unhealthy { code, expected }
    } else if latency > slow_after {
        Outcome::Degraded { code }
    } else {
        Outcome::Healthy { code }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOW: Duration = Duration::from_millis(500);

    #[test]
    fn matching_code_and_fast_is_healthy() {
        let o = classify(200, 200, Duration::from_millis(50), SLOW);
        assert_eq!(o, Outcome::Healthy { code: 200 });
    }

    #[test]
    fn matching_code_but_slow_is_degraded() {
        let o = classify(200, 200, Duration::from_millis(900), SLOW);
        assert_eq!(o, Outcome::Degraded { code: 200 });
    }

    #[test]
    fn exactly_at_limit_is_not_slow() {
        let o = classify(200, 200, SLOW, SLOW);
        assert_eq!(o, Outcome::Healthy { code: 200 });
    }

    #[test]
    fn wrong_code_is_unhealthy_even_if_fast() {
        let o = classify(503, 200, Duration::from_millis(10), SLOW);
        assert_eq!(o, Outcome::Unhealthy { code: 503, expected: 200 });
    }

    #[test]
    fn failure_flag_matches_exit_code_rules() {
        assert!(!Outcome::Healthy { code: 200 }.is_failure());
        assert!(!Outcome::Degraded { code: 200 }.is_failure());
        assert!(Outcome::Unhealthy { code: 500, expected: 200 }.is_failure());
        assert!(Outcome::Unreachable { error: ProbeError::Timeout }.is_failure());
    }
}
