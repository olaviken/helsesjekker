use futures::stream::{self, StreamExt};

use crate::model::{CheckResult, Target};
use crate::probe::Probe;

/// Kjører alle sjekkene med høyst `concurrency` samtidige forespørsler.
/// Resultatene kommer i samme rekkefølge som `targets`.
pub async fn run_checks<P: Probe>(
    probe: &P,
    targets: &[Target],
    concurrency: usize,
) -> Vec<CheckResult> {
    stream::iter(targets)
        .map(|target| probe.probe(target))
        .buffered(concurrency.max(1))
        .collect()
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Outcome;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    /// Falsk probe som holder styr på hvor mange sjekker som kjører samtidig.
    struct FakeProbe {
        active: AtomicUsize,
        max_seen: AtomicUsize,
    }

    impl FakeProbe {
        fn new() -> Self {
            Self { active: AtomicUsize::new(0), max_seen: AtomicUsize::new(0) }
        }
    }

    impl Probe for FakeProbe {
        async fn probe(&self, target: &Target) -> CheckResult {
            let now = self.active.fetch_add(1, SeqCst) + 1;
            self.max_seen.fetch_max(now, SeqCst);

            for _ in 0..5 {
                tokio::task::yield_now().await;
            }

            self.active.fetch_sub(1, SeqCst);
            CheckResult {
                url: target.url.clone(),
                outcome: Outcome::Healthy { code: target.expected },
                latency_ms: 0,
                checked_at_unix_ms: 0,
                redirects: vec![],
            }
        }
    }

    fn targets(n: usize) -> Vec<Target> {
        (0..n)
            .map(|i| Target { url: format!("http://host-{i}.test"), expected: 200 })
            .collect()
    }

    #[tokio::test]
    async fn keeps_input_order() {
        let probe = FakeProbe::new();
        let input = targets(6);

        let results = run_checks(&probe, &input, 3).await;

        let urls: Vec<_> = results.iter().map(|r| r.url.as_str()).collect();
        let expected: Vec<_> = input.iter().map(|t| t.url.as_str()).collect();
        assert_eq!(urls, expected);
    }

    #[tokio::test]
    async fn never_exceeds_concurrency_limit() {
        let probe = FakeProbe::new();

        run_checks(&probe, &targets(10), 3).await;

        let max = probe.max_seen.load(SeqCst);
        assert!(max <= 3, "saw {max} concurrent checks");
        assert!(max > 1, "expected some parallelism, saw {max}");
    }

    #[tokio::test]
    async fn limit_of_one_runs_sequentially() {
        let probe = FakeProbe::new();

        run_checks(&probe, &targets(4), 1).await;

        assert_eq!(probe.max_seen.load(SeqCst), 1);
    }

    #[tokio::test]
    async fn empty_target_list_gives_empty_result() {
        let probe = FakeProbe::new();
        let results = run_checks(&probe, &[], 4).await;
        assert!(results.is_empty());
    }
}
