use std::error::Error as _;
use std::future::Future;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use reqwest::{header::LOCATION, redirect::Policy, Client, Response};

use crate::model::{classify, CheckResult, Outcome, ProbeError, Redirect, Target};

/// Sendes som `User-Agent` hvis konfigurasjonen ikke setter en egen.
/// Enkelte tjenester (f.eks. Wikipedia) avviser forespørsler uten.
pub const DEFAULT_USER_AGENT: &str = concat!("helsesjekker/", env!("CARGO_PKG_VERSION"));

/// Hvor mange omdirigeringer som følges som standard.
pub const DEFAULT_MAX_REDIRECTS: usize = 5;

pub trait Probe {
    fn probe(&self, target: &Target) -> impl Future<Output = CheckResult> + Send;
}

#[derive(Clone)]
pub struct HttpProbe {
    client: Client,
    slow_after: Duration,
    max_redirects: usize,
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
        // Omdirigeringer følges manuelt i `probe`, så vi kan registrere hvert steg.
        let client = Client::builder()
            .user_agent(user_agent)
            .timeout(timeout)
            .redirect(Policy::none())
            .build()?;
        Ok(Self { client, slow_after, max_redirects: DEFAULT_MAX_REDIRECTS })
    }

    /// Hvor mange omdirigeringer som følges. 0 slår det helt av.
    pub fn with_max_redirects(mut self, max_redirects: usize) -> Self {
        self.max_redirects = max_redirects;
        self
    }
}

impl Probe for HttpProbe {
    async fn probe(&self, target: &Target) -> CheckResult {
        let checked_at_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);

        let start = Instant::now();
        let mut current = target.url.clone();
        let mut redirects: Vec<Redirect> = Vec::new();

        // Følg omdirigeringer så lenge svaret er en 3xx med gyldig Location,
        // statuskoden ikke er den vi forventer, og grensen ikke er nådd.
        // Tidsavbruddet gjelder per forespørsel.
        let response: Result<u16, ProbeError> = loop {
            match self.client.get(&current).send().await {
                Err(err) => break Err(map_error(err)),
                Ok(res) => {
                    let code = res.status().as_u16();
                    let wants_follow = code != target.expected
                        && res.status().is_redirection()
                        && redirects.len() < self.max_redirects;

                    if wants_follow {
                        if let Some(next) = next_location(&res) {
                            redirects.push(Redirect {
                                from: current.clone(),
                                code,
                                to: next.clone(),
                            });
                            current = next;
                            continue;
                        }
                    }
                    break Ok(code);
                }
            }
        };

        // Svartiden dekker hele kjeden.
        let latency = start.elapsed();

        let outcome = match response {
            Ok(code) => classify(code, target.expected, latency, self.slow_after),
            Err(error) => Outcome::Unreachable { error },
        };

        CheckResult {
            url: target.url.clone(),
            outcome,
            latency_ms: latency.as_millis() as u64,
            checked_at_unix_ms,
            redirects,
        }
    }
}

/// Leser `Location` og løser relative adresser mot URL-en som svarte.
/// Bare http og https følges.
fn next_location(res: &Response) -> Option<String> {
    let location = res.headers().get(LOCATION)?.to_str().ok()?;
    let next = res.url().join(location).ok()?;
    matches!(next.scheme(), "http" | "https").then(|| next.to_string())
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
        matchers::{header, method, path},
        Mock, MockServer, ResponseTemplate,
    };

    fn probe_with(timeout_ms: u64, slow_ms: u64) -> HttpProbe {
        HttpProbe::new(Duration::from_millis(timeout_ms), Duration::from_millis(slow_ms)).unwrap()
    }

    #[tokio::test]
    async fn does_not_follow_redirect_when_it_is_the_expected_code() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(301).insert_header("Location", "/ny"))
            .expect(1)
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 301 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Healthy { code: 301 });
        assert!(result.redirects.is_empty());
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

    #[tokio::test]
    async fn follows_redirect_and_checks_destination() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/gammel"))
            .respond_with(ResponseTemplate::new(301).insert_header("Location", "/ny"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/ny"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;

        let target = Target { url: format!("{}/gammel", server.uri()), expected: 200 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Healthy { code: 200 });
        assert_eq!(
            result.redirects,
            vec![Redirect {
                from: format!("{}/gammel", server.uri()),
                code: 301,
                to: format!("{}/ny", server.uri()),
            }]
        );
    }

    #[tokio::test]
    async fn redirect_to_failing_destination_is_unhealthy() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/a"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/b"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/b"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;

        let target = Target { url: format!("{}/a", server.uri()), expected: 200 };
        let result = probe_with(2000, 1000).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Unhealthy { code: 503, expected: 200 });
        assert_eq!(result.redirects.len(), 1);
    }

    #[tokio::test]
    async fn gives_up_after_max_redirects() {
        let server = MockServer::start().await;
        // Første forespørsel pluss to fulgte omdirigeringer gir tre treff.
        Mock::given(method("GET"))
            .and(path("/loop"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/loop"))
            .expect(3)
            .mount(&server)
            .await;

        let target = Target { url: format!("{}/loop", server.uri()), expected: 200 };
        let result = probe_with(2000, 1000).with_max_redirects(2).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Unhealthy { code: 302, expected: 200 });
        assert_eq!(result.redirects.len(), 2);
    }

    #[tokio::test]
    async fn zero_max_redirects_disables_following() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(302).insert_header("Location", "/b"))
            .expect(1)
            .mount(&server)
            .await;

        let target = Target { url: server.uri(), expected: 200 };
        let result = probe_with(2000, 1000).with_max_redirects(0).probe(&target).await;

        assert_eq!(result.outcome, Outcome::Unhealthy { code: 302, expected: 200 });
        assert!(result.redirects.is_empty());
    }
}
