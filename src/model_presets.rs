//! Named model presets shared by the CLI (`--local-model`) and the desktop
//! Models settings bucket. A preset switches the complete provider contract
//! (endpoint, model, credential, context window, vision support) so the same
//! selection behaves identically in `harness` and `harness-ui`.
//!
//! Every model reported by `opencode models` is represented here, grouped by
//! its OpenCode provider (OpenCode Go, OpenCode, Sarvam AI and local Ollama).

use anyhow::{bail, Result};

use crate::tools::harness::HarnessConfig;

pub(crate) const OLLAMA_BASE_URL: &str = "http://127.0.0.1:11434/v1";
pub(crate) const OPENCODE_GO_BASE_URL: &str = "https://opencode.ai/inference/go/openai/v1";
pub(crate) const OPENCODE_BASE_URL: &str = "https://opencode.ai/inference/openai/v1";
pub(crate) const SARVAM_BASE_URL: &str = "https://api.sarvam.ai/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresetProvider {
    Ollama,
    OpenCodeGo,
    OpenCode,
    Sarvam,
}

impl PresetProvider {
    #[cfg_attr(not(feature = "ui"), allow(dead_code))]
    pub(crate) fn label(self) -> &'static str {
        match self {
            PresetProvider::Ollama => "Ollama",
            PresetProvider::OpenCodeGo => "OpenCode Go",
            PresetProvider::OpenCode => "OpenCode",
            PresetProvider::Sarvam => "Sarvam AI",
        }
    }

    fn slug(self) -> &'static str {
        match self {
            PresetProvider::Ollama => "ollama",
            PresetProvider::OpenCodeGo => "opencode-go",
            PresetProvider::OpenCode => "opencode",
            PresetProvider::Sarvam => "sarvam",
        }
    }
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(feature = "ui"), allow(dead_code))]
pub(crate) struct ModelPreset {
    pub id: &'static str,
    pub label: &'static str,
    pub model: &'static str,
    pub provider: PresetProvider,
    pub base_url: &'static str,
    pub context_window_tokens: usize,
    pub vision_capable: bool,
    pub detail: &'static str,
}

pub(crate) const MODEL_PRESETS: &[ModelPreset] = &[
    ModelPreset {
        id: "qwen",
        label: "Qwen3.5 4B",
        model: "qwen3.5:4b",
        provider: PresetProvider::Ollama,
        base_url: OLLAMA_BASE_URL,
        context_window_tokens: 8192,
        vision_capable: true,
        detail: "Ollama · 8K context · text and image",
    },
    ModelPreset {
        id: "gemma",
        label: "Gemma 4 E4B",
        model: "gemma4:e4b",
        provider: PresetProvider::Ollama,
        base_url: OLLAMA_BASE_URL,
        context_window_tokens: 4096,
        vision_capable: true,
        detail: "Ollama · 4K context · text and image",
    },
    ModelPreset {
        id: "phi",
        label: "Phi-4 Mini Q4",
        model: "phi4-mini:3.8b-q4_K_M",
        provider: PresetProvider::Ollama,
        base_url: OLLAMA_BASE_URL,
        context_window_tokens: 8192,
        vision_capable: false,
        detail: "Ollama · 8K context · text · 2.5 GB",
    },
    ModelPreset {
        id: "deepseek-flash",
        label: "DeepSeek V4.1 Flash 1214",
        model: "deepseek-v4.1-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "deepseek-flash-fast",
        label: "DeepSeek V4.1 Flash 1214 Fast",
        model: "deepseek-v4.1-flash-fast",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · fast lane · text and image",
    },
    ModelPreset {
        id: "ollama-qwen3-0.6b",
        label: "Qwen3 0.6B",
        model: "qwen3:0.6b",
        provider: PresetProvider::Ollama,
        base_url: OLLAMA_BASE_URL,
        context_window_tokens: 32768,
        vision_capable: false,
        detail: "Ollama · 32K context · text",
    },
    ModelPreset {
        id: "opencode-go-beam-contributor",
        label: "Beam Contributor",
        model: "beam-contributor",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: false,
        detail: "OpenCode Go · 1048K context · text",
    },
    ModelPreset {
        id: "opencode-go-claude-haiku-5-5",
        label: "Claude Haiku 5.5",
        model: "claude-haiku-5-5",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-deepseek-v4-pro",
        label: "DeepSeek V4 Pro",
        model: "deepseek-v4-pro",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: false,
        detail: "OpenCode Go · 1M context · text",
    },
    ModelPreset {
        id: "opencode-go-gemini-4-argon",
        label: "Gemini 4 Argon",
        model: "gemini-4-argon",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-glm-5.3",
        label: "GLM-5.3",
        model: "glm-5.3",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: false,
        detail: "OpenCode Go · 1M context · text",
    },
    ModelPreset {
        id: "opencode-go-glm-5.3-fast",
        label: "GLM-5.3 Fast",
        model: "glm-5.3-fast",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: false,
        detail: "OpenCode Go · 1M context · text",
    },
    ModelPreset {
        id: "opencode-go-glm-5.3-flash",
        label: "GLM-5.3-Flash",
        model: "glm-5.3-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-glm-5.4",
        label: "GLM-5.4",
        model: "glm-5.4",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-gpt-5.6-luna",
        label: "GPT-5.6 Luna",
        model: "gpt-5.6-luna",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1050000,
        vision_capable: true,
        detail: "OpenCode Go · 1050K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-gpt-6-luna",
        label: "GPT-6 Luna",
        model: "gpt-6-luna",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1050000,
        vision_capable: true,
        detail: "OpenCode Go · 1050K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-grok-4.7",
        label: "Grok 4.7",
        model: "grok-4.7",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 500000,
        vision_capable: true,
        detail: "OpenCode Go · 500K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-hy4",
        label: "Hy4",
        model: "hy4",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-hy4-flash",
        label: "Hy4 flash",
        model: "hy4-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-iceman-contributor-free",
        label: "Iceman Contributor Free",
        model: "iceman-contributor-free",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 262144,
        vision_capable: false,
        detail: "OpenCode Go · 262K context · text",
    },
    ModelPreset {
        id: "opencode-go-kimi-k3",
        label: "Kimi K3",
        model: "kimi-k3",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-kimi-k3.1-pro",
        label: "Kimi K3.1 Pro",
        model: "kimi-k3.1-pro",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-kimi-k3.1-pro-fast",
        label: "Kimi K3.1 Pro Fast",
        model: "kimi-k3.1-pro-fast",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-kimi-k3.2-flash",
        label: "Kimi K3.2 Flash",
        model: "kimi-k3.2-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-longcat-2.5",
        label: "LongCat-2.5",
        model: "longcat-2.5",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-mimo-v2.6-flash",
        label: "MiMo-V2.6-Flash",
        model: "mimo-v2.6-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-mimo-v2.6-pro",
        label: "MiMo-V2.6-Pro",
        model: "mimo-v2.6-pro",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-minimax-m3",
        label: "MiniMax-M3",
        model: "minimax-m3",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-minimax-m3.1-flash",
        label: "MiniMax M3.1 Flash",
        model: "minimax-m3.1-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-minimax-m4",
        label: "MiniMax M4",
        model: "minimax-m4",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-muse-ember-1.1",
        label: "Muse Ember 1.1",
        model: "muse-ember-1.1",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode Go · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-go-qwen3.7-plus",
        label: "Qwen3.7 Plus",
        model: "qwen3.7-plus",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-qwen3.8-flash",
        label: "Qwen3.8 Flash",
        model: "qwen3.8-flash",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-qwen3.8-max",
        label: "Qwen3.8 Max",
        model: "qwen3.8-max",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-qwen4-max",
        label: "Qwen4 Max",
        model: "qwen4-max",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-step-5",
        label: "Step 5",
        model: "step-5",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1000000,
        vision_capable: true,
        detail: "OpenCode Go · 1M context · text and image",
    },
    ModelPreset {
        id: "opencode-go-subq-savant-1.4",
        label: "SubQ Savant 1.4",
        model: "subq-savant-1.4",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: false,
        detail: "OpenCode Go · 1048K context · text",
    },
    ModelPreset {
        id: "opencode-go-subq-savant-1.5",
        label: "SubQ Savant 1.5",
        model: "subq-savant-1.5",
        provider: PresetProvider::OpenCodeGo,
        base_url: OPENCODE_GO_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: false,
        detail: "OpenCode Go · 1048K context · text",
    },
    ModelPreset {
        id: "opencode-big-pickle",
        label: "Big Pickle",
        model: "big-pickle",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 200000,
        vision_capable: false,
        detail: "OpenCode · 200K context · text",
    },
    ModelPreset {
        id: "opencode-deepseek-v4.1-flash-free",
        label: "DeepSeek V4.1 Flash Free",
        model: "deepseek-v4.1-flash-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 200000,
        vision_capable: true,
        detail: "OpenCode · 200K context · text and image",
    },
    ModelPreset {
        id: "opencode-flint-v1.1-free",
        label: "Flint 1.1 Free",
        model: "flint-v1.1-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 262144,
        vision_capable: false,
        detail: "OpenCode · 262K context · text",
    },
    ModelPreset {
        id: "opencode-hy4-flash-free",
        label: "Hy4 flash Free",
        model: "hy4-flash-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-iceman-free",
        label: "Iceman Free",
        model: "iceman-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 262144,
        vision_capable: false,
        detail: "OpenCode · 262K context · text",
    },
    ModelPreset {
        id: "opencode-mimo-v2.6-flash-free",
        label: "MiMo-V2.6-Flash Free",
        model: "mimo-v2.6-flash-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 200000,
        vision_capable: true,
        detail: "OpenCode · 200K context · text and image",
    },
    ModelPreset {
        id: "opencode-muse-ember-1.1-free",
        label: "Muse Ember 1.1 Free",
        model: "muse-ember-1.1-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode · 1048K context · text and image",
    },
    ModelPreset {
        id: "opencode-nemotron-3.5-lightning-free",
        label: "Nemotron 3.5 Lightning Free",
        model: "nemotron-3.5-lightning-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 262144,
        vision_capable: false,
        detail: "OpenCode · 262K context · text",
    },
    ModelPreset {
        id: "opencode-nemotron-3.5-super-vl-free",
        label: "Nemotron 3.5 Super VL Free",
        model: "nemotron-3.5-super-vl-free",
        provider: PresetProvider::OpenCode,
        base_url: OPENCODE_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "OpenCode · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-deepseekv4.1-flash-1017",
        label: "DeepSeek V4.1 Flash 1017",
        model: "deepseekv4.1-flash-1017",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "Sarvam AI · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-deepseekv4.1-flash-1017-interactive",
        label: "DeepSeek V4.1 Flash 1017 Interactive",
        model: "deepseekv4.1-flash-1017-interactive",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "Sarvam AI · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-deepseekv4.1-flash-1214",
        label: "DeepSeek V4.1 Flash 1214",
        model: "deepseekv4.1-flash-1214",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "Sarvam AI · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-gemma4",
        label: "Gemma 4 31B IT",
        model: "gemma4",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 262144,
        vision_capable: true,
        detail: "Sarvam AI · 262K context · text and image",
    },
    ModelPreset {
        id: "sarvam-glm5.3",
        label: "GLM-5.3",
        model: "glm5.3",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: false,
        detail: "Sarvam AI · 1048K context · text",
    },
    ModelPreset {
        id: "sarvam-glm5.3-flash",
        label: "GLM-5.3-Flash",
        model: "glm5.3-flash",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "Sarvam AI · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-qwen38-27b",
        label: "Qwen3.8 27B",
        model: "qwen38-27b",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 1048576,
        vision_capable: true,
        detail: "Sarvam AI · 1048K context · text and image",
    },
    ModelPreset {
        id: "sarvam-sarvam-105b",
        label: "Sarvam-105B",
        model: "sarvam-105b",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 128000,
        vision_capable: false,
        detail: "Sarvam AI · 128K context · text",
    },
    ModelPreset {
        id: "sarvam-sarvam-105b-conversations",
        label: "Sarvam-105B Conversations",
        model: "sarvam-105b-conversations",
        provider: PresetProvider::Sarvam,
        base_url: SARVAM_BASE_URL,
        context_window_tokens: 32000,
        vision_capable: false,
        detail: "Sarvam AI · 32K context · text",
    },
];

fn normalize_name(raw: &str) -> String {
    let mut out = String::new();
    let mut last_sep = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' {
            out.push(ch);
            last_sep = false;
        } else if !last_sep {
            out.push('-');
            last_sep = true;
        }
    }
    out.trim_matches('-').to_string()
}

fn canonical_alias(normalized: &str) -> Option<&'static str> {
    // Accept both "opencode-deepseek-v4.1-flash-1214" and the bare model id.
    let bare = normalized.strip_prefix("opencode-").unwrap_or(normalized);
    match normalized {
        "opencode" => Some("deepseek-flash"),
        "opencode-fast" => Some("deepseek-flash-fast"),
        _ => match bare {
            "qwen" | "qwen3.5" | "qwen3.5-4b" => Some("qwen"),
            "gemma" | "gemma4" | "gemma4-e4b" => Some("gemma"),
            "phi" | "phi4-mini" | "phi4-mini-3.8b-q4-k-m" => Some("phi"),
            "deepseek-flash" | "flash" | "deepseek-v4.1-flash" | "deepseek-v4.1-flash-1214" => {
                Some("deepseek-flash")
            }
            "deepseek-flash-fast"
            | "flash-fast"
            | "deepseek-v4.1-flash-fast"
            | "deepseek-v4.1-flash-1214-fast" => Some("deepseek-flash-fast"),
            _ => None,
        },
    }
}

pub(crate) fn find_model_preset(name: &str) -> Option<&'static ModelPreset> {
    let normalized = normalize_name(name);
    // 1. Exact preset id (stable ids persisted by earlier versions).
    if let Some(preset) = MODEL_PRESETS.iter().find(|preset| preset.id == normalized) {
        return Some(preset);
    }
    // 2. Explicit provider/model spelling, for example `opencode-go/gpt-6-luna`,
    //    `opencode/big-pickle`, `sarvam/gemma4` or `ollama/qwen3:0.6b`.
    for preset in MODEL_PRESETS {
        let full = normalize_name(&format!("{}/{}", preset.provider.slug(), preset.model));
        if normalized == full {
            return Some(preset);
        }
    }
    // 3. Legacy friendly aliases.
    if let Some(id) = canonical_alias(&normalized) {
        if let Some(preset) = MODEL_PRESETS.iter().find(|preset| preset.id == id) {
            return Some(preset);
        }
    }
    // 4. Bare model id, for example `gpt-6-luna` or `big-pickle`.
    MODEL_PRESETS
        .iter()
        .find(|preset| normalize_name(preset.model) == normalized)
}

pub(crate) fn resolve_model_preset(name: &str) -> Result<&'static ModelPreset> {
    let normalized = normalize_name(name);
    if matches!(normalized.as_str(), "spark" | "spark-x2.5") {
        bail!("Spark-X2.5 is listed in Ollama's registry but its runtime architecture is not supported by the installed Ollama server");
    }
    find_model_preset(name).ok_or_else(|| {
        anyhow::anyhow!(
            "unknown model preset `{}`. Run `harness models` to list provider models, or use any OpenAI-compatible model id with a custom endpoint.",
            name.trim()
        )
    })
}

#[cfg_attr(not(feature = "ui"), allow(dead_code))]
pub(crate) fn models_for_provider(provider: PresetProvider) -> Vec<String> {
    MODEL_PRESETS
        .iter()
        .filter(|preset| preset.provider == provider)
        .map(|preset| preset.model.to_string())
        .collect()
}

/// Apply a preset to an in-memory configuration. Local Ollama presets clear
/// the active `api_key`; OpenCode Go/OpenCode presets resolve a credential from
/// `OPENCODE_API_KEY`, the saved `harness.opencode_api_key`, or an already
/// active OpenCode key. Sarvam presets resolve `SARVAM_API_KEY` or the saved
/// `harness.sarvam_api_key`. Harness never launches the OpenCode CLI for this:
/// credential lookup stays inside the Harness process (and cannot freeze the
/// desktop UI on an external process that waits on the OpenCode service).
pub(crate) fn apply_model_preset(config: &mut HarnessConfig, preset: &ModelPreset) -> Result<()> {
    let api_key = match preset.provider {
        PresetProvider::Ollama => None,
        PresetProvider::OpenCodeGo | PresetProvider::OpenCode => {
            Some(resolve_opencode_api_key(config)?)
        }
        PresetProvider::Sarvam => Some(resolve_sarvam_api_key(config)?),
    };
    apply_model_preset_with_key(config, preset, api_key);
    Ok(())
}

pub(crate) fn apply_model_preset_with_key(
    config: &mut HarnessConfig,
    preset: &ModelPreset,
    api_key: Option<String>,
) {
    config.base_url = preset.base_url.into();
    config.api_key = api_key;
    config.auto_discover_local = false;
    config.model = preset.model.into();
    config.context_window_tokens = Some(preset.context_window_tokens);
    config.context_input_budget_tokens = None;
    config.vision_capable = Some(preset.vision_capable);
    // DeepSeek V4.1 Flash does not accept the local `"none"` effort value.
    config.reasoning_effort = None;
}

pub(crate) fn resolve_opencode_api_key(config: &HarnessConfig) -> Result<String> {
    let env_key = std::env::var("OPENCODE_API_KEY").ok();
    resolve_opencode_api_key_from(
        env_key,
        config.opencode_api_key.as_deref(),
        config.api_key.as_deref(),
        &config.base_url,
    )
}

fn resolve_opencode_api_key_from(
    env_key: Option<String>,
    saved_key: Option<&str>,
    previous_key: Option<&str>,
    previous_base_url: &str,
) -> Result<String> {
    if let Some(key) = env_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
    {
        return Ok(key);
    }
    if let Some(key) = saved_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(key.to_string());
    }
    if previous_base_url
        .to_ascii_lowercase()
        .contains("opencode.ai/inference")
    {
        if let Some(key) = previous_key.map(str::trim).filter(|key| !key.is_empty()) {
            return Ok(key.to_string());
        }
    }
    bail!(
        "OpenCode API key not configured. Set OPENCODE_API_KEY or save harness.opencode_api_key in the Harness config."
    )
}

pub(crate) fn resolve_sarvam_api_key(config: &HarnessConfig) -> Result<String> {
    let env_key = std::env::var("SARVAM_API_KEY").ok();
    resolve_sarvam_api_key_from(
        env_key,
        config.sarvam_api_key.as_deref(),
        config.api_key.as_deref(),
        &config.base_url,
    )
}

fn resolve_sarvam_api_key_from(
    env_key: Option<String>,
    saved_key: Option<&str>,
    previous_key: Option<&str>,
    previous_base_url: &str,
) -> Result<String> {
    if let Some(key) = env_key
        .map(|k| k.trim().to_string())
        .filter(|k| !k.is_empty())
    {
        return Ok(key);
    }
    if let Some(key) = saved_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(key.to_string());
    }
    if previous_base_url
        .to_ascii_lowercase()
        .contains("api.sarvam.ai")
    {
        if let Some(key) = previous_key.map(str::trim).filter(|key| !key.is_empty()) {
            return Ok(key.to_string());
        }
    }
    bail!(
        "Sarvam AI API key not configured. Set SARVAM_API_KEY or save harness.sarvam_api_key in the Harness config."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_local_and_opencode_preset_aliases() {
        assert_eq!(find_model_preset("qwen").unwrap().model, "qwen3.5:4b");
        assert_eq!(find_model_preset("gemma4:e4b").unwrap().id, "gemma");
        assert_eq!(
            find_model_preset("phi4-mini:3.8b-q4_K_M").unwrap().id,
            "phi"
        );
        assert_eq!(
            find_model_preset("OpenCode DeepSeek V4.1 Flash 1214")
                .unwrap()
                .model,
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            find_model_preset("opencode deepseek v4.1 flash 1214 fast")
                .unwrap()
                .model,
            "deepseek-v4.1-flash-fast"
        );
        assert_eq!(
            find_model_preset("deepseek-v4.1-flash-fast").unwrap().id,
            "deepseek-flash-fast"
        );
        assert_eq!(
            find_model_preset("opencode/deepseek-v4.1-flash")
                .unwrap()
                .id,
            "deepseek-flash"
        );
        assert!(resolve_model_preset("spark")
            .unwrap_err()
            .to_string()
            .contains("not supported"));
        assert!(resolve_model_preset("missing").is_err());
    }

    #[test]
    fn exposes_every_opencode_model_across_providers() {
        assert_eq!(
            find_model_preset("opencode-go/gpt-6-luna").unwrap().model,
            "gpt-6-luna"
        );
        assert_eq!(
            find_model_preset("opencode/big-pickle").unwrap().provider,
            PresetProvider::OpenCode
        );
        assert_eq!(
            find_model_preset("sarvam/gemma4").unwrap().provider,
            PresetProvider::Sarvam
        );
        assert_eq!(
            find_model_preset("qwen3:0.6b").unwrap().provider,
            PresetProvider::Ollama
        );
        assert_eq!(
            find_model_preset("gemma4").unwrap().provider,
            PresetProvider::Ollama
        );
        assert_eq!(models_for_provider(PresetProvider::OpenCodeGo).len(), 34);
        assert_eq!(models_for_provider(PresetProvider::OpenCode).len(), 9);
        assert_eq!(models_for_provider(PresetProvider::Sarvam).len(), 9);
        assert_eq!(models_for_provider(PresetProvider::Ollama).len(), 4);
    }

    #[test]
    fn apply_presets_set_complete_provider_contract() {
        let mut cfg = HarnessConfig {
            api_key: Some("old-key".into()),
            reasoning_effort: Some("none".into()),
            ..Default::default()
        };

        let local = find_model_preset("gemma").unwrap();
        apply_model_preset_with_key(&mut cfg, local, None);
        assert_eq!(cfg.base_url, OLLAMA_BASE_URL);
        assert_eq!(cfg.model, "gemma4:e4b");
        assert_eq!(cfg.api_key, None);
        assert_eq!(cfg.context_window_tokens, Some(4096));
        assert_eq!(cfg.vision_capable, Some(true));
        assert!(!cfg.auto_discover_local);
        assert_eq!(cfg.reasoning_effort, None);

        let flash = find_model_preset("opencode deepseek v4.1 flash 1214").unwrap();
        apply_model_preset_with_key(&mut cfg, flash, Some("oc-key".into()));
        assert_eq!(cfg.base_url, OPENCODE_GO_BASE_URL);
        assert_eq!(cfg.model, "deepseek-v4.1-flash");
        assert_eq!(cfg.api_key.as_deref(), Some("oc-key"));
        assert_eq!(cfg.context_window_tokens, Some(1_000_000));
        assert_eq!(cfg.vision_capable, Some(true));
        assert!(!cfg.auto_discover_local);
        assert_eq!(cfg.reasoning_effort, None);

        let fast = find_model_preset("opencode deepseek v4.1 flash 1214 fast").unwrap();
        apply_model_preset_with_key(&mut cfg, fast, Some("oc-key".into()));
        assert_eq!(cfg.model, "deepseek-v4.1-flash-fast");
        let opencode_go_models = models_for_provider(PresetProvider::OpenCodeGo);
        assert!(opencode_go_models.contains(&"deepseek-v4.1-flash".to_string()));
        assert!(opencode_go_models.contains(&"deepseek-v4.1-flash-fast".to_string()));
        assert!(opencode_go_models.contains(&"gpt-6-luna".to_string()));

        let mut stored = HarnessConfig {
            opencode_api_key: Some("saved-oc-key".into()),
            ..Default::default()
        };
        apply_model_preset(&mut stored, flash).unwrap();
        assert_eq!(stored.api_key.as_deref(), Some("saved-oc-key"));
        assert_eq!(stored.opencode_api_key.as_deref(), Some("saved-oc-key"));
        apply_model_preset(&mut stored, local).unwrap();
        assert_eq!(stored.api_key, None);
        assert_eq!(stored.opencode_api_key.as_deref(), Some("saved-oc-key"));

        let mut sarvam = HarnessConfig {
            sarvam_api_key: Some("saved-sarvam-key".into()),
            ..Default::default()
        };
        let gemma = find_model_preset("sarvam/gemma4").unwrap();
        apply_model_preset(&mut sarvam, gemma).unwrap();
        assert_eq!(sarvam.base_url, SARVAM_BASE_URL);
        assert_eq!(sarvam.model, "gemma4");
        assert_eq!(sarvam.api_key.as_deref(), Some("saved-sarvam-key"));
    }

    #[test]
    fn opencode_key_resolution_prefers_env_then_saved_then_active_key() {
        let key = resolve_opencode_api_key_from(
            Some(" env-key ".into()),
            Some("saved"),
            Some("old"),
            OPENCODE_GO_BASE_URL,
        )
        .unwrap();
        assert_eq!(key, "env-key");

        let key =
            resolve_opencode_api_key_from(None, Some("saved-key"), Some("old"), OLLAMA_BASE_URL)
                .unwrap();
        assert_eq!(key, "saved-key");

        let key = resolve_opencode_api_key_from(None, None, Some("existing"), OPENCODE_GO_BASE_URL)
            .unwrap();
        assert_eq!(key, "existing");

        let key =
            resolve_opencode_api_key_from(None, None, Some("existing"), OPENCODE_BASE_URL).unwrap();
        assert_eq!(key, "existing");

        let err = resolve_opencode_api_key_from(None, None, Some("x"), OLLAMA_BASE_URL)
            .unwrap_err()
            .to_string();
        assert!(err.contains("OPENCODE_API_KEY"));
        assert!(err.contains("opencode_api_key"));
    }

    #[test]
    fn sarvam_key_resolution_prefers_env_then_saved_then_active_key() {
        let key = resolve_sarvam_api_key_from(
            Some(" env-sarvam ".into()),
            Some("saved"),
            Some("old"),
            SARVAM_BASE_URL,
        )
        .unwrap();
        assert_eq!(key, "env-sarvam");
        let key =
            resolve_sarvam_api_key_from(None, Some("saved-key"), Some("old"), OLLAMA_BASE_URL)
                .unwrap();
        assert_eq!(key, "saved-key");
        let key =
            resolve_sarvam_api_key_from(None, None, Some("existing"), SARVAM_BASE_URL).unwrap();
        assert_eq!(key, "existing");
        let err = resolve_sarvam_api_key_from(None, None, Some("x"), OLLAMA_BASE_URL)
            .unwrap_err()
            .to_string();
        assert!(err.contains("SARVAM_API_KEY"));
        assert!(err.contains("sarvam_api_key"));
    }
}
