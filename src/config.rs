use std::fmt;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

use crate::model::Target;

#[derive(Debug, Deserialize)]
pub struct Config {
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_slow_after_ms")]
    pub slow_after_ms: u64,
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// Valgfri `User-Agent`. Hvis den mangler, brukes standardverdien i `probe`.
    pub user_agent: Option<String>,
    /// Hvor mange omdirigeringer som følges. 0 slår det av.
    #[serde(default = "default_max_redirects")]
    pub max_redirects: usize,
    pub targets: Vec<Target>,
}

fn default_timeout_ms() -> u64 {
    5000
}

fn default_slow_after_ms() -> u64 {
    1000
}

fn default_concurrency() -> usize {
    8
}

fn default_max_redirects() -> usize {
    5
}

#[derive(Debug)]
pub enum ConfigError {
    Read(std::io::Error),
    Parse(toml::de::Error),
    Invalid(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Read(e) => write!(f, "could not read config file: {e}"),
            ConfigError::Parse(e) => write!(f, "could not parse config file: {e}"),
            ConfigError::Invalid(msg) => write!(f, "invalid config: {msg}"),
        }
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = fs::read_to_string(path).map_err(ConfigError::Read)?;
        Config::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Config, ConfigError> {
        let config: Config = toml::from_str(text).map_err(ConfigError::Parse)?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.targets.is_empty() {
            return Err(ConfigError::Invalid("no targets listed".into()));
        }
        if self.concurrency == 0 {
            return Err(ConfigError::Invalid("concurrency must be at least 1".into()));
        }
        if self.timeout_ms == 0 {
            return Err(ConfigError::Invalid("timeout_ms must be greater than 0".into()));
        }
        if let Some(ua) = &self.user_agent {
            if ua.trim().is_empty() {
                return Err(ConfigError::Invalid("user_agent must not be blank".into()));
            }
        }
        for t in &self.targets {
            if !(t.url.starts_with("http://") || t.url.starts_with("https://")) {
                return Err(ConfigError::Invalid(format!(
                    "target url must start with http:// or https://: {}",
                    t.url
                )));
            }
        }
        Ok(())
    }

    pub fn timeout(&self) -> Duration {
        Duration::from_millis(self.timeout_ms)
    }

    pub fn slow_after(&self) -> Duration {
        Duration::from_millis(self.slow_after_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_config() {
        let cfg = Config::parse(
            r#"
            timeout_ms = 3000
            slow_after_ms = 500
            concurrency = 4

            [[targets]]
            url = "https://example.com"
            expected = 200
            "#,
        )
        .unwrap();

        assert_eq!(cfg.timeout_ms, 3000);
        assert_eq!(cfg.slow_after_ms, 500);
        assert_eq!(cfg.concurrency, 4);
        assert_eq!(cfg.targets.len(), 1);
        assert_eq!(cfg.targets[0].expected, 200);
    }

    #[test]
    fn uses_defaults_when_settings_are_missing() {
        let cfg = Config::parse(
            r#"
            [[targets]]
            url = "http://localhost:8080/health"
            expected = 200
            "#,
        )
        .unwrap();

        assert_eq!(cfg.timeout_ms, 5000);
        assert_eq!(cfg.slow_after_ms, 1000);
        assert_eq!(cfg.concurrency, 8);
        assert_eq!(cfg.user_agent, None);
        assert_eq!(cfg.max_redirects, 5);
    }

    #[test]
    fn parses_max_redirects() {
        let cfg = Config::parse(
            r#"
            max_redirects = 0

            [[targets]]
            url = "https://example.com"
            expected = 200
            "#,
        )
        .unwrap();

        assert_eq!(cfg.max_redirects, 0);
    }

    #[test]
    fn parses_custom_user_agent() {
        let cfg = Config::parse(
            r#"
            user_agent = "helsesjekker/0.1 (contact: you@example.com)"

            [[targets]]
            url = "https://example.com"
            expected = 200
            "#,
        )
        .unwrap();

        assert_eq!(
            cfg.user_agent.as_deref(),
            Some("helsesjekker/0.1 (contact: you@example.com)")
        );
    }

    #[test]
    fn rejects_blank_user_agent() {
        let err = Config::parse(
            r#"
            user_agent = "   "

            [[targets]]
            url = "https://example.com"
            expected = 200
            "#,
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn rejects_empty_target_list() {
        let err = Config::parse("targets = []").unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn rejects_zero_concurrency() {
        let err = Config::parse(
            r#"
            concurrency = 0

            [[targets]]
            url = "https://example.com"
            expected = 200
            "#,
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn rejects_non_http_url() {
        let err = Config::parse(
            r#"
            [[targets]]
            url = "example.com"
            expected = 200
            "#,
        )
        .unwrap_err();
        assert!(matches!(err, ConfigError::Invalid(_)));
    }

    #[test]
    fn rejects_malformed_toml() {
        let err = Config::parse("this is not toml").unwrap_err();
        assert!(matches!(err, ConfigError::Parse(_)));
    }
}
