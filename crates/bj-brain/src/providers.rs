//! AI providers the planner can use, chosen in the app (onboarding or Settings) or in `.env`.
//!
//! The app keeps the provider, model and endpoint in its settings and the API key in the OS
//! credential store (Windows Credential Manager, macOS Keychain); keys never go to a plain file.
//! `.env` still works and is used when the app has no provider set.

use crate::{AnthropicPlanner, OpenAiPlanner, Planner};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// One provider the app offers.
#[derive(Debug, Clone, Copy)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// One line on why you would pick it.
    pub blurb: &'static str,
    /// OpenAI-compatible endpoint (empty for Anthropic, which has its own API).
    pub base: &'static str,
    /// Needs an API key.
    pub keyed: bool,
    /// Runs on this computer (nothing leaves it).
    pub local: bool,
    /// Where to get a key, or how to install it.
    pub get_url: &'static str,
    /// Key variable in `.env` (also read as a fallback).
    pub env_key: &'static str,
    /// Model picked when none is chosen yet (empty: pick from the list the provider reports).
    pub default_model: &'static str,
}

pub const PROVIDERS: &[ProviderInfo] = &[
    ProviderInfo {
        id: "anthropic",
        name: "Claude",
        blurb: "Most reliable at driving apps. Pay per use; a command costs a fraction of a cent.",
        base: "",
        keyed: true,
        local: false,
        get_url: "https://console.anthropic.com/settings/keys",
        env_key: "ANTHROPIC_API_KEY",
        default_model: crate::DEFAULT_MODEL,
    },
    ProviderInfo {
        id: "openai",
        name: "OpenAI",
        blurb: "GPT models with your OpenAI key.",
        base: "https://api.openai.com/v1",
        keyed: true,
        local: false,
        get_url: "https://platform.openai.com/api-keys",
        env_key: "OPENAI_API_KEY",
        default_model: "",
    },
    ProviderInfo {
        id: "ollama",
        name: "Ollama",
        blurb: "Free and private: a model running on this computer. Needs a good GPU.",
        base: "http://localhost:11434/v1",
        keyed: false,
        local: true,
        get_url: "https://ollama.com/download",
        env_key: "",
        default_model: "",
    },
    ProviderInfo {
        id: "lmstudio",
        name: "LM Studio",
        blurb: "Free and private: LM Studio's local server on this computer.",
        base: "http://localhost:1234/v1",
        keyed: false,
        local: true,
        get_url: "https://lmstudio.ai",
        env_key: "",
        default_model: "",
    },
    ProviderInfo {
        id: "openrouter",
        name: "OpenRouter",
        blurb: "One key for hundreds of models from many labs.",
        base: "https://openrouter.ai/api/v1",
        keyed: true,
        local: false,
        get_url: "https://openrouter.ai/keys",
        env_key: "OPENROUTER_API_KEY",
        default_model: "",
    },
    ProviderInfo {
        id: "gemini",
        name: "Gemini",
        blurb: "Google's models with a Google AI Studio key.",
        base: "https://generativelanguage.googleapis.com/v1beta/openai",
        keyed: true,
        local: false,
        get_url: "https://aistudio.google.com/apikey",
        env_key: "GEMINI_API_KEY",
        default_model: "",
    },
    ProviderInfo {
        id: "groq",
        name: "Groq",
        blurb: "Very fast open models.",
        base: "https://api.groq.com/openai/v1",
        keyed: true,
        local: false,
        get_url: "https://console.groq.com/keys",
        env_key: "GROQ_API_KEY",
        default_model: "",
    },
    ProviderInfo {
        id: "deepseek",
        name: "DeepSeek",
        blurb: "Low-cost models from DeepSeek.",
        base: "https://api.deepseek.com/v1",
        keyed: true,
        local: false,
        get_url: "https://platform.deepseek.com/api_keys",
        env_key: "DEEPSEEK_API_KEY",
        default_model: "",
    },
    ProviderInfo {
        id: "custom",
        name: "Other",
        blurb: "Any OpenAI-compatible endpoint (vLLM, a company gateway, …).",
        base: "",
        keyed: false,
        local: false,
        get_url: "",
        env_key: "BJ_API_KEY",
        default_model: "",
    },
];

pub fn info(id: &str) -> Option<&'static ProviderInfo> {
    PROVIDERS.iter().find(|p| p.id == id)
}

/// What the planner should use. `key: None` means "look it up" (credential store, then `.env`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderConfig {
    pub provider: String,
    pub model: String,
    /// Overrides the provider's endpoint (always used for "custom").
    pub base_url: String,
    pub key: Option<String>,
}

impl ProviderConfig {
    pub fn info(&self) -> Option<&'static ProviderInfo> {
        info(&self.provider)
    }
    pub fn base(&self) -> String {
        let b = if self.base_url.trim().is_empty() { self.info().map(|i| i.base).unwrap_or("") } else { self.base_url.trim() };
        b.trim_end_matches('/').to_string()
    }
    /// The key to use: the one given, else the stored one, else `.env`.
    pub fn resolved_key(&self) -> Option<String> {
        if let Some(k) = self.key.as_ref().filter(|k| !k.trim().is_empty()) {
            return Some(k.trim().to_string());
        }
        if let Some(k) = secrets::get(&self.provider) {
            return Some(k);
        }
        crate::load_dotenv();
        let var = self.info().map(|i| i.env_key).unwrap_or("");
        [var, "BJ_API_KEY"].iter().filter(|v| !v.is_empty()).find_map(|v| std::env::var(v).ok().filter(|k| !k.is_empty()))
    }
}

/// Build the planner for this configuration.
pub fn planner_from_config(cfg: &ProviderConfig) -> Result<Arc<dyn Planner>> {
    let info = cfg.info().ok_or_else(|| anyhow!("unknown provider {:?}", cfg.provider))?;
    let key = cfg.resolved_key();
    if info.keyed && key.is_none() {
        bail!("{} needs an API key", info.name);
    }
    if cfg.provider == "anthropic" {
        let model = if cfg.model.is_empty() { crate::DEFAULT_MODEL.to_string() } else { cfg.model.clone() };
        return Ok(Arc::new(AnthropicPlanner::new(key.unwrap_or_default(), model)?));
    }
    let base = cfg.base();
    if base.is_empty() {
        bail!("{} needs an endpoint address", info.name);
    }
    if cfg.model.is_empty() {
        bail!("pick a {} model", info.name);
    }
    Ok(Arc::new(OpenAiPlanner::new(&cfg.provider, &base, key, &cfg.model)?))
}

/// The result of checking a provider: it answered, and these models are available.
#[derive(Debug, Clone)]
pub struct Check {
    pub models: Vec<String>,
}

/// Check the endpoint and key by listing models (free: no tokens are used).
pub fn check(cfg: &ProviderConfig) -> Result<Check> {
    let info = cfg.info().ok_or_else(|| anyhow!("unknown provider"))?;
    let key = cfg.resolved_key();
    if info.keyed && key.is_none() {
        bail!("Paste your {} API key first", info.name);
    }
    let local = info.local || cfg.base().contains("localhost") || cfg.base().contains("127.0.0.1");
    let http = reqwest::blocking::Client::builder().timeout(Duration::from_secs(if local { 4 } else { 15 })).build()?;
    let req = if cfg.provider == "anthropic" {
        http.get("https://api.anthropic.com/v1/models?limit=100")
            .header("x-api-key", key.clone().unwrap_or_default())
            .header("anthropic-version", "2023-06-01")
    } else {
        let base = cfg.base();
        if base.is_empty() {
            bail!("Enter the endpoint address (it ends in /v1)");
        }
        let r = http.get(format!("{base}/models"));
        match &key {
            Some(k) => r.bearer_auth(k),
            None => r,
        }
    };
    let resp = req.send().map_err(|e| {
        if local {
            anyhow!("{} is not running on this computer. Start it and try again.", info.name)
        } else if e.is_timeout() {
            anyhow!("{} did not answer in time. Check your internet connection.", info.name)
        } else {
            anyhow!("Could not reach {}: {}", info.name, short_err(&e.to_string()))
        }
    })?;
    let status = resp.status();
    let body: Value = resp.json().unwrap_or_default();
    match status.as_u16() {
        200..=299 => {}
        401 | 403 => bail!("{} did not accept this key. Check it and paste it again.", info.name),
        404 => bail!("That address does not look like an OpenAI-compatible /v1 endpoint."),
        429 => bail!("{} says: too many requests or no credit left on this account.", info.name),
        s => bail!("{} answered {s}: {}", info.name, short_err(&body.to_string())),
    }
    let mut models: Vec<String> = body["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
    // Hosted lists mix in embedding, audio and image models that cannot plan.
    models.retain(|m| {
        let l = m.to_lowercase();
        !["embed", "whisper", "tts", "dall-e", "image", "audio", "moderation", "transcribe", "realtime", "search"].iter().any(|x| l.contains(x))
    });
    if cfg.provider == "anthropic" {
        // Cheapest first: a command is a short plan, so the small model is the sensible default.
        models.sort_by_key(|m| (if m.contains("haiku") { 0 } else if m.contains("sonnet") { 1 } else { 2 }, std::cmp::Reverse(m.clone())));
    } else {
        models.sort();
    }
    Ok(Check { models })
}

fn short_err(s: &str) -> String {
    let s: String = s.chars().take(140).collect();
    s.replace('\n', " ")
}

/// Short, friendly model names: "claude-haiku-5-5" → "Claude Haiku 5.5".
pub fn pretty_model(id: &str) -> String {
    let id = id.rsplit('/').next().unwrap_or(id);
    if let Some(rest) = id.strip_prefix("claude-") {
        let mut parts: Vec<String> = vec!["Claude".into()];
        let mut nums = vec![];
        for p in rest.split('-') {
            if p.chars().all(|c| c.is_ascii_digit()) && p.len() <= 2 {
                nums.push(p.to_string());
            } else if p.len() < 8 {
                let mut c = p.chars();
                parts.push(c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default());
            }
        }
        if !nums.is_empty() {
            parts.push(nums.join("."));
        }
        return parts.join(" ");
    }
    id.to_string()
}

/// API keys in the OS credential store, one per provider ("bungeejump:<provider>").
pub mod secrets {
    const SERVICE: &str = "bungeejump";

    /// Save (or replace) the key. An empty key deletes it.
    pub fn set(provider: &str, key: &str) -> anyhow::Result<()> {
        if key.trim().is_empty() {
            return delete(provider);
        }
        imp::set(&format!("{SERVICE}:{provider}"), provider, key.trim())
    }
    pub fn get(provider: &str) -> Option<String> {
        imp::get(&format!("{SERVICE}:{provider}"), provider).filter(|k| !k.is_empty())
    }
    pub fn delete(provider: &str) -> anyhow::Result<()> {
        imp::delete(&format!("{SERVICE}:{provider}"), provider)
    }
    /// Where keys are kept, for the UI.
    pub fn store_name() -> &'static str {
        if cfg!(windows) {
            "Windows Credential Manager"
        } else if cfg!(target_os = "macos") {
            "the macOS Keychain"
        } else {
            "this app's settings"
        }
    }

    #[cfg(windows)]
    mod imp {
        use windows::core::{HSTRING, PWSTR};
        use windows::Win32::Security::Credentials::*;

        pub fn set(target: &str, user: &str, key: &str) -> anyhow::Result<()> {
            let mut target_w: Vec<u16> = target.encode_utf16().chain([0]).collect();
            let mut user_w: Vec<u16> = user.encode_utf16().chain([0]).collect();
            let mut blob = key.as_bytes().to_vec();
            let cred = CREDENTIALW {
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target_w.as_mut_ptr()),
                UserName: PWSTR(user_w.as_mut_ptr()),
                CredentialBlobSize: blob.len() as u32,
                CredentialBlob: blob.as_mut_ptr(),
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                ..Default::default()
            };
            let r = unsafe { CredWriteW(&cred, 0) };
            blob.iter_mut().for_each(|b| *b = 0);
            r.map_err(|e| anyhow::anyhow!("could not save the key: {e}"))
        }

        pub fn get(target: &str, _user: &str) -> Option<String> {
            let mut p: *mut CREDENTIALW = std::ptr::null_mut();
            unsafe {
                CredReadW(&HSTRING::from(target), CRED_TYPE_GENERIC, None, &mut p).ok()?;
                let c = &*p;
                let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
                let key = String::from_utf8(bytes.to_vec()).ok();
                CredFree(p as *const _);
                key
            }
        }

        pub fn delete(target: &str, _user: &str) -> anyhow::Result<()> {
            match unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) } {
                Ok(()) => Ok(()),
                // Nothing stored is fine.
                Err(e) if e.code() == windows::Win32::Foundation::ERROR_NOT_FOUND.to_hresult() => Ok(()),
                Err(e) => Err(anyhow::anyhow!("could not delete the key: {e}")),
            }
        }
    }

    /// macOS: the login Keychain through `/usr/bin/security`. The key goes in on stdin
    /// (`security -i`), never on a command line other processes could read.
    #[cfg(target_os = "macos")]
    mod imp {
        use std::io::Write;
        use std::process::{Command, Stdio};

        fn quote(s: &str) -> String {
            format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
        }

        pub fn set(target: &str, user: &str, key: &str) -> anyhow::Result<()> {
            let mut child = Command::new("/usr/bin/security").arg("-i").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
            let line = format!("add-generic-password -U -s {} -a {} -l {} -w {}\n", quote(target), quote(user), quote("bungeejump API key"), quote(key));
            child.stdin.take().unwrap().write_all(line.as_bytes())?;
            let out = child.wait_with_output()?;
            if !out.status.success() {
                anyhow::bail!("could not save the key in the Keychain: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
            Ok(())
        }

        pub fn get(target: &str, user: &str) -> Option<String> {
            let out = Command::new("/usr/bin/security").args(["find-generic-password", "-s", target, "-a", user, "-w"]).output().ok()?;
            out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim_end_matches('\n').to_string())
        }

        pub fn delete(target: &str, user: &str) -> anyhow::Result<()> {
            let _ = Command::new("/usr/bin/security").args(["delete-generic-password", "-s", target, "-a", user]).output()?;
            Ok(())
        }
    }

    /// Elsewhere (Linux builds): no store yet; keys come from `.env`.
    #[cfg(not(any(windows, target_os = "macos")))]
    mod imp {
        pub fn set(_: &str, _: &str, _: &str) -> anyhow::Result<()> {
            anyhow::bail!("no credential store on this system: put the key in .env")
        }
        pub fn get(_: &str, _: &str) -> Option<String> {
            None
        }
        pub fn delete(_: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_is_complete() {
        for p in PROVIDERS {
            assert!(info(p.id).is_some());
            assert!(p.id == "anthropic" || p.id == "custom" || p.base.starts_with("http"), "{}", p.id);
            assert!(!p.keyed || !p.env_key.is_empty(), "{}", p.id);
        }
    }

    #[test]
    fn model_names_read_well() {
        assert_eq!(pretty_model("claude-haiku-5-5"), "Claude Haiku 5.5");
        assert_eq!(pretty_model("claude-opus-4-8"), "Claude Opus 4.8");
        assert_eq!(pretty_model("qwen2.5:7b"), "qwen2.5:7b");
    }

    #[test]
    fn custom_needs_an_endpoint() {
        let cfg = ProviderConfig { provider: "custom".into(), model: "m".into(), ..Default::default() };
        assert!(planner_from_config(&cfg).is_err());
    }

    #[test]
    #[cfg(any(windows, target_os = "macos"))]
    fn keys_round_trip_through_the_os_store() {
        let id = "bj-selftest";
        secrets::set(id, "  not-a-real-key-123  ").unwrap();
        assert_eq!(secrets::get(id).as_deref(), Some("not-a-real-key-123"));
        secrets::set(id, "replaced").unwrap();
        assert_eq!(secrets::get(id).as_deref(), Some("replaced"));
        secrets::delete(id).unwrap();
        assert_eq!(secrets::get(id), None);
        secrets::delete(id).unwrap(); // deleting twice is fine
    }

    #[test]
    fn local_check_fails_fast_and_kindly() {
        // Nothing listens on this port: the message must say so, not dump an error chain.
        let cfg = ProviderConfig { provider: "ollama".into(), base_url: "http://127.0.0.1:9/v1".into(), ..Default::default() };
        let e = check(&cfg).unwrap_err().to_string();
        assert!(e.contains("not running"), "{e}");
    }
}
