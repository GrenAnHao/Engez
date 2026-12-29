use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt as _;

use reqwest::multipart::{Form, Part};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::config::{AiConfig, provider_supports_remote_audio, resolve_api_root, resolve_chat_url};
use crate::error::{AiError, Result};
use crate::tts::{DEFAULT_TTS_MODEL, DEFAULT_TTS_VOICE};
use crate::types::{
    ConnectionTestResult, GeneratedUnit, RoleplayContext, RoleplayReply, RoleplayTurnInput,
    SentenceAnalysis, SpeakingFeedback, WordExplanation,
};

pub struct AiClient {
    http: reqwest::Client,
    base_url: String,
    chat_path: String,
    api_key: String,
    model: String,
    whisper_model: String,
    whisper_cpp_bin: Option<PathBuf>,
    whisper_cpp_model: Option<PathBuf>,
    timeout_secs: u64,
    whisper_timeout_secs: u64,
}

#[derive(Debug, Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
    temperature: f32,
}

#[derive(Debug, Serialize)]
struct ChatMessage<'a> {
    role: &'a str,
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Debug, Deserialize)]
struct ChatResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Debug, Deserialize)]
struct ChatChoice {
    message: ChatChoiceMessage,
}

#[derive(Debug, Deserialize)]
struct ChatChoiceMessage {
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TranslationEnvelope {
    translation: String,
}

#[derive(Debug, Deserialize)]
struct TranscriptionEnvelope {
    text: String,
}

#[derive(Debug, Serialize)]
struct SpeechRequest<'a> {
    model: &'a str,
    input: &'a str,
    voice: &'a str,
    response_format: &'static str,
    speed: f64,
}

#[derive(Debug, Deserialize)]
struct PingEnvelope {
    ok: bool,
}

impl AiClient {
    pub fn from_config(config: AiConfig) -> Result<Self> {
        let timeout_secs = config.timeout_secs.max(1);
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
            .map_err(|e| AiError::Network(e.to_string()))?;

        Ok(Self {
            http,
            base_url: config.base_url.trim_end_matches('/').to_owned(),
            chat_path: config.chat_path.trim().to_owned(),
            api_key: config.api_key,
            model: config.model,
            whisper_model: config.whisper_model,
            whisper_cpp_bin: config.whisper_cpp_bin,
            whisper_cpp_model: config.whisper_cpp_model,
            timeout_secs,
            whisper_timeout_secs: config.whisper_timeout_secs.max(1),
        })
    }

    pub fn from_env_or_file(config_path: Option<&Path>) -> Result<Self> {
        Self::from_config(AiConfig::load(config_path))
    }

    pub fn chat_endpoint_url(&self) -> String {
        resolve_chat_url(&self.base_url, &self.chat_path)
    }

    pub fn has_api_key(&self) -> bool {
        !self.api_key.trim().is_empty()
    }

    pub fn uses_local_whisper(&self) -> bool {
        self.whisper_cpp_bin.is_some()
    }

    pub fn supports_remote_asr(&self) -> bool {
        self.has_api_key() && provider_supports_remote_audio(&self.base_url)
    }

    pub fn has_asr_backend(&self) -> bool {
        self.uses_local_whisper() || self.supports_remote_asr()
    }

    pub fn timeout_secs(&self) -> u64 {
        self.timeout_secs
    }

    pub fn whisper_timeout_secs(&self) -> u64 {
        self.whisper_timeout_secs
    }

    pub async fn explain_word(&self, word: &str, context: &str) -> Result<WordExplanation> {
        let word = word.trim();
        let context = context.trim();
        if word.is_empty() {
            return Err(AiError::InvalidInput("word must not be empty".to_owned()));
        }
        if context.is_empty() {
            return Err(AiError::InvalidInput(
                "context sentence must not be empty for explain_word".to_owned(),
            ));
        }

        let system = "You are a precise English vocabulary tutor. Respond with strict JSON only matching {\"word\": string, \"phonetic\": string|null, \"meanings\": string[], \"examples\": string[], \"collocations\": string[]}. Always explain the word strictly in the given context sentence.";
        let user = format!("Target word: {word}\nContext sentence: {context}");
        self.chat_json(system, &user).await
    }

    pub async fn split_sentence(&self, sentence: &str) -> Result<SentenceAnalysis> {
        let sentence = sentence.trim();
        if sentence.is_empty() {
            return Err(AiError::InvalidInput(
                "sentence must not be empty".to_owned(),
            ));
        }

        let system = "You are an English syntax tutor. Respond with strict JSON only matching {\"original\": string, \"clauses\": [{\"text\": string, \"role\": string, \"explanation\": string}], \"key_vocab\": string[], \"translation\": string}.";
        let user = format!("Analyze this sentence:\n{sentence}");
        self.chat_json(system, &user).await
    }

    pub async fn correct_speaking(
        &self,
        target: &str,
        transcript: &str,
    ) -> Result<SpeakingFeedback> {
        let target = target.trim();
        let transcript = transcript.trim();
        if target.is_empty() || transcript.is_empty() {
            return Err(AiError::InvalidInput(
                "target and transcript must not be empty".to_owned(),
            ));
        }

        let system = "You are an English speaking coach. Evaluate expression and grammar only. Do NOT perform phoneme-level pronunciation scoring and do NOT include any pronunciation/phoneme score fields. Respond with strict JSON only matching {\"transcript\": string, \"issues\": [{\"original\": string, \"corrected\": string, \"error_type\": string, \"explanation\": string}], \"overall_comment\": string}.";
        let user = format!("Target sentence: {target}\nLearner transcript: {transcript}");
        self.chat_json(system, &user).await
    }

    pub async fn translate_segment(&self, text: &str) -> Result<String> {
        let text = text.trim();
        if text.is_empty() {
            return Err(AiError::InvalidInput("text must not be empty".to_owned()));
        }

        let system = "You are a concise English-to-Chinese translator. Respond with strict JSON only matching {\"translation\": string}.";
        let env: TranslationEnvelope = self.chat_json(system, text).await?;
        let trimmed = env.translation.trim().to_owned();
        if trimmed.is_empty() {
            return Err(AiError::JsonParse {
                message: "translation field was empty".to_owned(),
                raw: env.translation,
            });
        }
        Ok(trimmed)
    }

    pub async fn synthesize_speech_openai(
        &self,
        text: &str,
        voice: Option<&str>,
        model: Option<&str>,
        speed: f64,
    ) -> Result<Vec<u8>> {
        let input = text.trim();
        if input.is_empty() {
            return Err(AiError::InvalidInput(
                "TTS text must not be empty".to_owned(),
            ));
        }
        self.require_api_key()?;
        let norm_speed = if speed.is_finite() && speed > 0.0 {
            speed.clamp(0.5, 1.5)
        } else {
            1.0
        };
        let payload = SpeechRequest {
            model: model
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_TTS_MODEL),
            input,
            voice: voice
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_TTS_VOICE),
            response_format: "mp3",
            speed: norm_speed,
        };

        let url = format!("{}/audio/speech", resolve_api_root(&self.base_url));
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.map_err(|e| self.map_reqwest_error(e))?;
            return Err(AiError::HttpStatus {
                status: status.as_u16(),
                body: truncate_body(&body),
            });
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| self.map_reqwest_error(e))?
            .to_vec();
        if bytes.is_empty() {
            return Err(AiError::Network(
                "audio/speech returned empty response body".to_owned(),
            ));
        }
        Ok(bytes)
    }

    pub async fn generate_custom_unit(
        &self,
        request: &str,
        cefr: &str,
        goal: &str,
        known_words: &[String],
        recent_mistakes: &[String],
    ) -> Result<GeneratedUnit> {
        let request = request.trim();
        if request.is_empty() {
            return Err(AiError::InvalidInput(
                "custom unit request must not be empty".to_owned(),
            ));
        }
        let known_slice: Vec<&str> = known_words.iter().take(30).map(String::as_str).collect();
        let mistake_slice: Vec<&str> = recent_mistakes
            .iter()
            .take(10)
            .map(String::as_str)
            .collect();

        let system = "You are an expert CEFR English curriculum designer. Generate an i+1 micro-lesson calibrated to the learner's CEFR level, goal, known vocabulary, and recent mistakes. Respond with strict JSON only matching {\"title\": string, \"summary\": string, \"est_minutes\": number, \"lines\": [{\"speaker\": string|null, \"text\": string, \"translation\": string}], \"key_vocab\": [{\"lemma\": string, \"phrase\": string, \"meaning\": string, \"note\": string|null}], \"exercises\": [{\"id\": string, \"kind\": \"multiple_choice\"|\"cloze\"|\"word_order\"|\"dictation\", \"prompt\": string, \"audio_text\": string|null, \"options\": string[], \"answer\": string, \"explanation\": string|null}], \"speaking_prompts\": [{\"prompt_zh\": string, \"prompt_en\": string, \"template_a1\": string, \"keywords_a2\": string[], \"hint_b1\": string}]}.";
        let user = format!(
            "CEFR level: {cefr}\nGoal: {goal}\nKnown words sample: {}\nRecent mistakes to revisit: {}\nLearner request: {request}",
            known_slice.join(", "),
            mistake_slice.join(" | "),
        );

        let unit: GeneratedUnit = self.chat_json(system, &user).await?;
        if unit.title.trim().is_empty() || unit.lines.is_empty() {
            return Err(AiError::JsonParse {
                message: "generated unit must contain non-empty title and lines".to_owned(),
                raw: format!("title={:?}, lines={}", unit.title, unit.lines.len()),
            });
        }
        Ok(unit)
    }

    pub async fn reply_roleplay(
        &self,
        ctx: &RoleplayContext,
        history: &[RoleplayTurnInput],
        user_utterance: &str,
    ) -> Result<RoleplayReply> {
        let user_utterance = user_utterance.trim();
        if user_utterance.is_empty() {
            return Err(AiError::InvalidInput(
                "user utterance must not be empty".to_owned(),
            ));
        }

        let transcript_history = history
            .iter()
            .rev()
            .take(10)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|t| format!("{}: {}", t.role, t.text))
            .collect::<Vec<_>>()
            .join("\n");

        let system = "You are a supportive real-life English roleplay partner and speaking coach. Stay in character, calibrate vocabulary to the learner's CEFR level, and evaluate expression and grammar only. Do NOT perform phoneme-level pronunciation scoring and do NOT include pronunciation score fields. Return at most 3 concrete issues. Respond with strict JSON only matching {\"reply\": string, \"translation\": string, \"natural_rewrite\": string|null, \"issues\": [{\"original\": string, \"corrected\": string, \"error_type\": string, \"explanation\": string}], \"next_turn_hints\": string[]}.";
        let user = format!(
            "Scenario: {} ({})\nAI role: {}\nLearner role: {}\nCEFR: {}\nTarget words: {}\nRecent mistakes: {}\nHistory:\n{}\nLatest learner line: {}",
            ctx.scenario_title,
            ctx.setting,
            ctx.ai_role,
            ctx.user_role,
            ctx.cefr,
            ctx.target_words.join(", "),
            ctx.recent_mistakes.join(" | "),
            transcript_history,
            user_utterance,
        );

        let mut reply: RoleplayReply = self.chat_json(system, &user).await?;
        if reply.reply.trim().is_empty() {
            return Err(AiError::JsonParse {
                message: "roleplay reply field was empty".to_owned(),
                raw: reply.reply,
            });
        }
        reply.issues.truncate(3);
        Ok(reply)
    }

    pub async fn test_connection(&self) -> Result<ConnectionTestResult> {
        self.require_api_key()?;
        let start = Instant::now();
        let system = "Connection check. Respond with strict JSON only matching {\"ok\": true}.";
        let env: PingEnvelope = self.chat_json(system, "ping").await?;
        if !env.ok {
            return Err(AiError::JsonParse {
                message: "connection check returned ok=false".to_owned(),
                raw: "{\"ok\":false}".to_owned(),
            });
        }
        Ok(ConnectionTestResult {
            model: self.model.clone(),
            latency_ms: start.elapsed().as_millis() as u64,
        })
    }

    pub async fn transcribe(&self, audio_path: &Path) -> Result<String> {
        self.transcribe_with_cancel(audio_path, None).await
    }

    /// Transcribes audio with an optional shared cancellation flag.
    ///
    /// Local `whisper.cpp` runs as a `tokio::process` child with `kill_on_drop(true)` and a
    /// dedicated `whisper_timeout_secs` budget; on timeout or cancellation the child is
    /// explicitly killed and reaped. On Windows, `taskkill /T /F` terminates the whole process
    /// tree first (including wrapper `.cmd`/`.bat` grandchildren holding pipes open). Remote
    /// Whisper HTTP upload likewise aborts on cancellation.
    pub async fn transcribe_with_cancel(
        &self,
        audio_path: &Path,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<String> {
        if cancel_requested(&cancel) {
            return Err(AiError::Cancelled);
        }
        if !audio_path.is_file() {
            return Err(AiError::Io(format!(
                "audio file not found: {}",
                audio_path.display()
            )));
        }

        if let Some(bin) = &self.whisper_cpp_bin {
            let timeout = Duration::from_secs(self.whisper_timeout_secs.max(1));
            return run_local_whisper_bounded(
                bin,
                self.whisper_cpp_model.as_deref(),
                audio_path,
                timeout,
                cancel,
            )
            .await;
        }

        if !provider_supports_remote_audio(&self.base_url) {
            return Err(AiError::FeatureDisabled(
                "当前 AI 接口仅提供对话能力（不支持 /audio/transcriptions 语音转写）；请在设置中配置本地 whisper.cpp 路径与模型，或切换支持 Whisper 的服务商".to_owned(),
            ));
        }

        self.require_api_key()?;
        let remote_fut = self.transcribe_remote_whisper(audio_path);
        tokio::pin!(remote_fut);
        match cancel {
            None => remote_fut.await,
            Some(flag) => {
                let mut ticker = tokio::time::interval(Duration::from_millis(60));
                ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                loop {
                    tokio::select! {
                        r = &mut remote_fut => return r,
                        _ = ticker.tick() => {
                            if flag.load(Ordering::SeqCst) {
                                return Err(AiError::Cancelled);
                            }
                        }
                    }
                }
            }
        }
    }

    async fn transcribe_remote_whisper(&self, audio_path: &Path) -> Result<String> {
        let bytes = tokio::fs::read(audio_path)
            .await
            .map_err(|e| AiError::Io(format!("failed to read {}: {e}", audio_path.display())))?;
        let file_name = audio_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("audio.wav")
            .to_owned();

        let file_part = Part::bytes(bytes)
            .file_name(file_name)
            .mime_str("application/octet-stream")
            .map_err(|e| AiError::InvalidInput(e.to_string()))?;
        let form = Form::new()
            .text("model", self.whisper_model.clone())
            .part("file", file_part);

        let url = format!("{}/audio/transcriptions", resolve_api_root(&self.base_url));
        let resp = self
            .http
            .post(&url)
            .bearer_auth(&self.api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        let body = resp.text().await.map_err(|e| self.map_reqwest_error(e))?;
        if !status.is_success() {
            return Err(AiError::HttpStatus {
                status: status.as_u16(),
                body: truncate_body(&body),
            });
        }

        if let Ok(env) = serde_json::from_str::<TranscriptionEnvelope>(&body) {
            Ok(env.text.trim().to_owned())
        } else {
            let trimmed = body.trim();
            if trimmed.is_empty() {
                Err(AiError::JsonParse {
                    message: "empty transcription response".to_owned(),
                    raw: body,
                })
            } else {
                Ok(trimmed.to_owned())
            }
        }
    }

    fn require_api_key(&self) -> Result<()> {
        if self.api_key.trim().is_empty() {
            return Err(AiError::ConfigMissing(
                "missing API key (set ENGLISH_STUDIO_AI_API_KEY, DEEPSEEK_API_KEY, OPENAI_API_KEY, or [ai].api_key in config.toml)".to_owned(),
            ));
        }
        Ok(())
    }

    async fn chat_json<T: DeserializeOwned>(&self, system: &str, user: &str) -> Result<T> {
        self.require_api_key()?;
        let url = self.chat_endpoint_url();

        let (status, body) = self.send_chat_request(&url, system, user, true).await?;
        let (status, body) =
            if matches!(status.as_u16(), 400 | 422) && is_response_format_unsupported(&body) {
                self.send_chat_request(&url, system, user, false).await?
            } else {
                (status, body)
            };

        if !status.is_success() {
            return Err(AiError::HttpStatus {
                status: status.as_u16(),
                body: truncate_body(&body),
            });
        }

        let chat: ChatResponse = serde_json::from_str(&body).map_err(|e| AiError::JsonParse {
            message: format!("invalid chat completion envelope: {e}"),
            raw: truncate_body(&body),
        })?;
        let content = chat
            .choices
            .into_iter()
            .next()
            .ok_or_else(|| AiError::JsonParse {
                message: "chat completion returned no choices".to_owned(),
                raw: truncate_body(&body),
            })?
            .message
            .content
            .unwrap_or_default();

        if content.trim().is_empty() {
            return Err(AiError::JsonParse {
                message: "chat completion returned empty content".to_owned(),
                raw: truncate_body(&body),
            });
        }

        parse_json_from_content(&content)
    }

    async fn send_chat_request(
        &self,
        url: &str,
        system: &str,
        user: &str,
        use_json_response_format: bool,
    ) -> Result<(reqwest::StatusCode, String)> {
        let payload = ChatRequest {
            model: &self.model,
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: system,
                },
                ChatMessage {
                    role: "user",
                    content: user,
                },
            ],
            response_format: use_json_response_format.then_some(ResponseFormat {
                kind: "json_object",
            }),
            temperature: 0.2,
        };

        let resp = self
            .http
            .post(url)
            .bearer_auth(&self.api_key)
            .json(&payload)
            .send()
            .await
            .map_err(|e| self.map_reqwest_error(e))?;

        let status = resp.status();
        let body = resp.text().await.map_err(|e| self.map_reqwest_error(e))?;
        Ok((status, body))
    }

    fn map_reqwest_error(&self, err: reqwest::Error) -> AiError {
        if err.is_timeout() {
            AiError::Timeout {
                timeout_secs: self.timeout_secs,
            }
        } else {
            // reqwest's Display appends `for url (...)` with the full query string unless removed.
            AiError::Network(redact_sensitive_text(&err.without_url().to_string()))
        }
    }
}

fn cancel_requested(cancel: &Option<Arc<AtomicBool>>) -> bool {
    cancel
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
}

async fn run_local_whisper_bounded(
    bin: &Path,
    model: Option<&Path>,
    audio_path: &Path,
    timeout: Duration,
    cancel: Option<Arc<AtomicBool>>,
) -> Result<String> {
    let mut cmd = tokio::process::Command::new(bin);
    #[cfg(unix)]
    if let Some(dir) = bin.parent() {
        // Prepend the bundle's own directory so sibling libwhisper.so*/libggml*.so* libraries load
        // without mutating the parent process environment.
        let mut search_paths = vec![dir.to_path_buf()];
        if let Some(existing) = std::env::var_os("LD_LIBRARY_PATH") {
            search_paths.extend(std::env::split_paths(&existing));
        }
        if let Ok(joined) = std::env::join_paths(search_paths) {
            cmd.env("LD_LIBRARY_PATH", joined);
        }
    }
    if let Some(model_path) = model {
        cmd.arg("-m").arg(model_path);
    }
    cmd.arg("-f").arg(audio_path).arg("-nt");
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|e| AiError::Io(format!("failed to invoke {}: {e}", bin.display())))?;
    let child_pid = child.id();
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let out_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stdout_pipe.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });
    let err_task = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(s) = stderr_pipe.as_mut() {
            let _ = s.read_to_end(&mut buf).await;
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let status = loop {
        tokio::select! {
            st = child.wait() => {
                break st.map_err(|e| AiError::Io(format!("failed waiting for {}: {e}", bin.display())))?;
            }
            _ = ticker.tick() => {
                if cancel_requested(&cancel) {
                    terminate_whisper_child(&mut child, child_pid).await;
                    out_task.abort();
                    err_task.abort();
                    let _ = out_task.await;
                    let _ = err_task.await;
                    return Err(AiError::Cancelled);
                }
                if Instant::now() >= deadline {
                    terminate_whisper_child(&mut child, child_pid).await;
                    out_task.abort();
                    err_task.abort();
                    let _ = out_task.await;
                    let _ = err_task.await;
                    return Err(AiError::Timeout {
                        timeout_secs: timeout.as_secs(),
                    });
                }
            }
        }
    };

    let stdout_bytes = out_task.await.unwrap_or_default();
    let stderr_bytes = err_task.await.unwrap_or_default();
    if !status.success() {
        return Err(AiError::ProcessFailed {
            code: status.code(),
            stderr: String::from_utf8_lossy(&stderr_bytes).trim().to_owned(),
        });
    }
    Ok(String::from_utf8_lossy(&stdout_bytes).trim().to_owned())
}

async fn terminate_whisper_child(child: &mut tokio::process::Child, pid: Option<u32>) {
    // On Windows wrapper scripts spawn `cmd.exe`; kill its tree BEFORE killing `cmd.exe` so the
    // parent/child relationship is still intact and grandchildren cannot keep pipes open.
    #[cfg(windows)]
    if let Some(pid) = pid {
        let pid_arg = pid.to_string();
        let mut taskkill = tokio::process::Command::new("taskkill");
        taskkill
            .arg("/PID")
            .arg(&pid_arg)
            .arg("/T")
            .arg("/F")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(3), taskkill.status()).await;
    }
    #[cfg(not(windows))]
    let _ = pid;

    let _ = child.kill().await;
    let _ = child.wait().await;
}

fn is_response_format_unsupported(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    lower.contains("response_format") || lower.contains("json_object")
}

fn parse_json_from_content<T: DeserializeOwned>(raw: &str) -> Result<T> {
    let without_think = strip_leading_think_blocks(raw);
    let candidate = strip_markdown_fence(without_think);
    match serde_json::from_str::<T>(candidate) {
        Ok(val) => Ok(val),
        Err(first_err) => {
            if let Some(obj) = extract_balanced_json_object(candidate)
                && let Ok(val) = serde_json::from_str::<T>(obj)
            {
                return Ok(val);
            }
            Err(AiError::JsonParse {
                message: first_err.to_string(),
                raw: truncate_body(raw),
            })
        }
    }
}

fn strip_leading_think_blocks(raw: &str) -> &str {
    let mut cur = raw.trim_start();
    loop {
        if cur.len() >= 7 && cur[..7].eq_ignore_ascii_case("<think>") {
            let after_open = &cur[7..];
            if let Some(idx) = find_ascii_case_insensitive(after_open, "</think>") {
                cur = after_open[idx + "</think>".len()..].trim_start();
                continue;
            }
        }
        break;
    }
    cur.trim()
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return None;
    }
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

fn extract_balanced_json_object(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let start = bytes.iter().position(|&b| b == b'{')?;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escape = false;

    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&s[start..=start + offset]);
                }
            }
            _ => {}
        }
    }
    None
}

fn strip_markdown_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```") {
        let after_lang = rest
            .strip_prefix("json")
            .or_else(|| rest.strip_prefix("JSON"))
            .unwrap_or(rest)
            .trim_start();
        if let Some(inner) = after_lang.strip_suffix("```") {
            return inner.trim();
        }
    }
    trimmed
}

fn truncate_body(s: &str) -> String {
    const MAX: usize = 512;
    // Redact BEFORE truncating so a cut never leaves an unmasked prefix of a secret visible.
    let redacted = redact_sensitive_text(s);
    if redacted.chars().count() <= MAX {
        redacted
    } else {
        let mut out: String = redacted.chars().take(MAX).collect();
        out.push_str("...");
        out
    }
}

const REDACTED_PLACEHOLDER: &str = "***REDACTED***";
const SENSITIVE_PARAM_NAMES: [&str; 6] = [
    "access_token",
    "api-key",
    "api_key",
    "apikey",
    "token",
    "key",
];

/// Masks `sk-...`, `Bearer ...`, Google `AIza...` keys, and sensitive `name=value` (or quoted
/// JSON `"name": "value"`) parameters. Pure char scanning keeps arbitrary UTF-8 input panic-free.
pub(crate) fn redact_sensitive_text(input: &str) -> String {
    redact_param_values(&redact_standalone_tokens(input))
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn redact_standalone_tokens(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < n {
        let at_boundary = i == 0 || !is_token_char(chars[i - 1]);
        if at_boundary && i + 3 < n && chars[i] == 's' && chars[i + 1] == 'k' && chars[i + 2] == '-'
        {
            let mut j = i + 3;
            while j < n && is_token_char(chars[j]) {
                j += 1;
            }
            if j - (i + 3) >= 8 {
                out.push_str("sk-***REDACTED***");
                i = j;
                continue;
            }
        }
        if at_boundary && i + 7 < n {
            let hdr = &chars[i..i + 7];
            let is_bearer = hdr
                .iter()
                .zip(['b', 'e', 'a', 'r', 'e', 'r', ' '])
                .all(|(a, b)| a.to_ascii_lowercase() == b);
            if is_bearer {
                let mut j = i + 7;
                while j < n && !chars[j].is_whitespace() {
                    j += 1;
                }
                if j > i + 7 {
                    out.push_str("Bearer ***REDACTED***");
                    i = j;
                    continue;
                }
            }
        }
        if at_boundary
            && i + 4 <= n
            && chars[i] == 'A'
            && chars[i + 1] == 'I'
            && chars[i + 2] == 'z'
            && chars[i + 3] == 'a'
        {
            let mut j = i + 4;
            while j < n && is_token_char(chars[j]) {
                j += 1;
            }
            if j - (i + 4) >= 35 {
                out.push_str("AIza***REDACTED***");
                i = j;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn is_value_delimiter(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '&' | '"' | '\'' | ';' | ')' | '}' | ']' | ',' | '*' | '#' | '<' | '>' | '`'
        )
}

fn match_sensitive_param_name(chars: &[char], start: usize) -> Option<usize> {
    for name in SENSITIVE_PARAM_NAMES {
        let len = name.len();
        if start + len <= chars.len()
            && chars[start..start + len]
                .iter()
                .zip(name.chars())
                .all(|(a, b)| a.eq_ignore_ascii_case(&b))
        {
            return Some(start + len);
        }
    }
    None
}

/// Returns `(value_start, value_end)` char indices when a sensitive parameter at `start` has
/// a non-empty value of at least 8 characters, stopping before its closing delimiter/quote.
fn sensitive_value_span(chars: &[char], start: usize) -> Option<(usize, usize)> {
    let n = chars.len();
    let opening_key_quote = match chars.get(start) {
        Some(q @ ('"' | '\'')) => Some(*q),
        _ => None,
    };
    let name_start = if opening_key_quote.is_some() {
        start + 1
    } else {
        start
    };
    let name_end = match_sensitive_param_name(chars, name_start)?;
    let mut cursor = name_end;
    if let Some(q) = opening_key_quote {
        if chars.get(cursor).copied() != Some(q) {
            return None;
        }
        cursor += 1;
    }
    while cursor < n && chars[cursor].is_whitespace() {
        cursor += 1;
    }
    let separator = *chars.get(cursor)?;
    // Unquoted parameters use `=`; quoted JSON keys also allow `:`.
    if separator != '=' && !(opening_key_quote.is_some() && separator == ':') {
        return None;
    }
    cursor += 1;
    while cursor < n && chars[cursor].is_whitespace() {
        cursor += 1;
    }
    let value_quote = match chars.get(cursor) {
        Some(q @ ('"' | '\'')) => Some(*q),
        _ => None,
    };
    if value_quote.is_some() {
        cursor += 1;
    }
    let value_start = cursor;
    if let Some(q) = value_quote {
        while cursor < n && chars[cursor] != q {
            cursor += 1;
        }
    } else {
        while cursor < n && !is_value_delimiter(chars[cursor]) {
            cursor += 1;
        }
    }
    if cursor - value_start >= 8 {
        Some((value_start, cursor))
    } else {
        None
    }
}

fn redact_param_values(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < n {
        let at_boundary = i == 0 || !is_token_char(chars[i - 1]);
        // Standalone-token pass already masked values such as `key=sk-***REDACTED***`; treating
        // `*` as a value delimiter keeps those canonical `sk-***REDACTED***` spellings intact.
        if at_boundary && let Some((value_start, value_end)) = sensitive_value_span(&chars, i) {
            out.extend(chars[i..value_start].iter().copied());
            out.push_str(REDACTED_PLACEHOLDER);
            i = value_end;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

#[cfg(test)]
mod redaction_tests {
    use super::{redact_sensitive_text, truncate_body};

    #[test]
    fn masks_all_supported_secret_shapes_without_false_positives() {
        let google_key = format!("AIza{}", "Ab1_-".repeat(7));
        let input = format!(
            "url?api-key=abcdef123456789&token=tok123456789&access_token=acc12345678 \
             API_KEY = abcdefghijkl apikey=12345678 KEY=abcd1234 \
             Bearer BeArErSecret123 bEaReR secondtok99 sk-abcdef123456789 {google_key} \
             \"key\": \"jsonsecret123\", \"token\": \"jsonsecret456\""
        );
        let clean = redact_sensitive_text(&input);
        for secret in [
            "abcdef123456789",
            "tok123456789",
            "acc12345678",
            "abcdefghijkl",
            "12345678",
            "abcd1234",
            "BeArErSecret123",
            "secondtok99",
            google_key.as_str(),
            "jsonsecret123",
            "jsonsecret456",
        ] {
            assert!(!clean.contains(secret), "secret {secret} leaked in {clean}");
        }
        assert!(clean.contains("api-key=***REDACTED***"));
        assert!(clean.contains("sk-***REDACTED***"));
        assert!(clean.contains("Bearer ***REDACTED***"));
        assert!(clean.contains("AIza***REDACTED***"));
        assert!(clean.contains("\"key\": \"***REDACTED***\""));

        let harmless = "task-list key=value key word key=a monkey=abcdef123456 task-key=abcdef123456 \
                        sk-short \"monkey\": \"abcdef123456\"";
        assert_eq!(redact_sensitive_text(harmless), harmless);

        let short_google = format!("AIza{}", "a".repeat(34));
        assert_eq!(
            redact_sensitive_text(&format!("{short_google} 中文🦀")),
            format!("{short_google} 中文🦀")
        );
    }

    #[test]
    fn redacts_before_truncating_to_512_chars() {
        let secret = "s".repeat(40);
        let body = format!("{} api-key={} {}", "x".repeat(480), secret, "尾".repeat(80));
        let out = truncate_body(&body);
        assert!(!out.contains(&secret), "secret leaked in {out}");
        assert!(out.contains("api-key=***REDACTED***"), "got {out}");
        assert_eq!(out.chars().count(), 515);
        assert!(out.ends_with("..."));

        // Token straddling the 512-char boundary must never leak a prefix either.
        let boundary_body = format!("{} token={}", "x".repeat(500), "t".repeat(30));
        let boundary_out = truncate_body(&boundary_body);
        assert!(!boundary_out.contains("tttttttt"), "got {boundary_out}");
    }
}
