use std::error::Error as _;
use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{redirect::Policy, Client};

use crate::model::{classify, CheckResult, Outcome, ProbeError, Target};

/// Sendes som `User-Agent` hvis konfigurasjonen ikke setter en egen.
/// Enkelte tjenester (f.eks. Wikipedia) avviser forespørsler uten.
pub const DEFAULT_USER_AGENT: &str = concat!("helsesjekker/", env!("CARGO_PKG_VERSION"));

pub trait Probe {
    fn probe(&self, target: &Target) -> impl Future<Output = CheckResult> + Send;
}

#[derive(Clone)]
pub struct HttpProbe {
    client: Client,
    slow_after: Duration,
}

impl HttpProbe {
    pub fn new(timeout: Duration, slow_after: Duration) -> Result<Self, reqwest::Error> {
        Self::with_user_agent(timeout, slow_after, DEFAULT_USER_AGENT)
    }

    pub fn with_user_agent(
        timeout: Duration,
        slow_after: Duration,
        user_agent: &str,
    ) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .user_agent(user_agent)
            .timeout(timeout)
            .redirect(Policy::none())
            .build()?;
        Ok(Self { client, slow_after })
    }
}

impl Probe for HttpProbe {
    async fn probe(&self, target: &Target) -> CheckResult {
        let checked_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);

        let start = Instant::now();
        let response = self.client.get(&target.url).send().await;
        let latency = start.elapsed();

        let outcome = match response {
            Ok(res) => classify(
                res.status().as_u16(),
                target.expected,
                latency,
                self.slow_after,
            ),
            Err(err) => Outcome::Unreachable { error: map_error(err) },
        };

        CheckResult {
            url: target.url.clone(),
            outcome,
            latency_ms: latency.as_millis() as u64,
            checked_at_unix_ms,
        }
    }
}

fn map_error(err: reqwest::Error) -> ProbeError {
    if err.is_timeout() {
        return ProbeError::Timeout;
    }
    let is_connect = err.is_connect();
    // URL-en kan inneholde passord eller token
    let err = err.without_url();

    // Den egentlige årsaken ligger ofte nede i source-kjeden
    let mut detail = err.to_string();
    let mut source = err.source();
    while let Some(cause) = source {
        detail.push_str(&format!(": {cause}"));
        source = cause.source();
    }

    if is_connect {
        ProbeError::Connect(detail)
    } else {
        ProbeError::Other(detail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::{
        matchers::{header, method},
        Mock, MockServer, ResponseTemplate,
    };

    fn probe_with(timeout_ms: u64, slow_ms: u64) -> HttpProbe {
        HttpProbe::new(Duration::from_millis(timeout_ms), Duration::from_millis(slow_ms)).unwrap()
    }

    #[tokio::test]
    async fn follows_no_redirects() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(301).insert_header("Location", "/ny"))
            .expect(1)
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 301 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Healthy { code: 301 });
    }

    #[tokio::test]
    async fn wrong_status_is_unhealthy() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 200 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Unhealthy { code: 503, expected: 200 });
    }

    #[tokio::test]
    async fn slow_response_is_degraded() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_millis(300)))
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 200 };
        let result = probe_with(2000, 100).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Degraded { code: 200 });
    }

    #[tokio::test]
    async fn timeout_is_unreachable() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_delay(Duration::from_secs(2)))
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 200 };
        let result = probe_with(200, 100).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Unreachable { error: ProbeError::Timeout });
    }

    #[tokio::test]
    async fn refused_connection_is_unreachable() {
        // Port 1 er nesten aldri åpen lokalt
        let target = Target { url: "http://127.0.0.1:1".into(), expected: 200 };
        let result = probe_with(1000, 500).probe(&target).await;

        assert!(matches!(
            result.outcome,
            Outcome::Unreachable { error: ProbeError::Connect(_) }
        ));
    }

    #[tokio::test]
    async fn sends_default_user_agent() {
        let server = MockServer::start().await;
        // Uten riktig header svarer mock-serveren 404, og testen feiler.
        Mock::given(method("GET"))
            .and(header("user-agent", DEFAULT_USER_AGENT))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 200 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Healthy { code: 200 });
    }

    #[tokio::test]
    async fn sends_custom_user_agent() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(header("user-agent", "min-sjekk/9.9 (kontakt: test@example.com)"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let probe = HttpProbe::with_user_agent(
            Duration::from_millis(2000),
            Duration::from_millis(1000),
            "min-sjekk/9.9 (kontakt: test@example.com)",
        )
        .unwrap();
        let target = Target { url: server.uri(), expected: 200 };
        let result = probe.probe(&target).await;

        assert_eq!(result.outcome, Outcome::Healthy { code: 200 });
    }

    #[test]
    fn invalid_user_agent_is_rejected_when_building_client() {
        let built = HttpProbe::with_user_agent(
            Duration::from_secs(1),
            Duration::from_secs(1),
            "ugyldig\nheader",
        );
        assert!(built.is_err());
    }
}
