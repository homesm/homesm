//! Gemini, Google's AI model, with the person's own API key from Google AI
//! Studio: the same device and the same bounds as Claude ([`crate::ai`]),
//! asked through Google's Gemini API (`models.generateContent`, not
//! streamed, at most 1,024 output tokens with its thinking, thinking level
//! `LOW`).

use std::time::Duration;

use homesm_base::time::{HOUR, SECOND};
use serde_json::{Value, json};

use crate::ai::{Answer, Got, HOLD_BILLING, HOLD_RATE, HOLD_REFUSED, MAX_ANSWER, MAX_TOKENS, model_name};
use crate::http;

/// The models offered, the first the default: by id, with their names.
pub const MODELS: &[(&str, &str, &str)] = &[
    (
        "gemini-3.5-flash-lite",
        "Gemini 3.5 Flash-Lite",
        "fast, and costs least",
    ),
    ("gemini-3.8-flash", "Gemini 3.8 Flash", "more thorough"),
    (
        "gemini-4-carbon",
        "Gemini 4 Carbon",
        "the most capable, and costs most",
    ),
];
/// The largest answer read.
pub const BODY_LIMIT: usize = 256 * 1024;

/// One question to the Gemini API. The key goes in a header and the
/// question in the body, neither of which is ever logged.
pub(crate) fn request(
    base: &str,
    key: &str,
    model: &str,
    system: &str,
    prompt: &str,
    timeout: Duration,
) -> http::Request {
    let body = json!({
        "systemInstruction": { "parts": [{ "text": system }] },
        "contents": [{ "role": "user", "parts": [{ "text": prompt }] }],
        "generationConfig": {
            "maxOutputTokens": MAX_TOKENS,
            "thinkingConfig": { "thinkingLevel": "LOW" },
        },
    });
    http::Request::post(
        format!(
            "{base}/v1beta/models/{}:generateContent",
            homesm_modkit::https::encode_component(model)
        ),
        BODY_LIMIT,
    )
    .private()
    .header("x-goog-api-key", key)
    .json(&body)
    .timeout(timeout)
}

/// Google's own words for an error, at most 200 characters.
fn error_message(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let m = v["error"]["message"].as_str()?.trim();
    (!m.is_empty()).then(|| m.chars().take(200).collect())
}

/// Reads the answer to a request, by its status and its body.
pub(crate) fn read(result: Result<http::Response, String>, model: &str, now: i64) -> Got {
    let mut out = Got {
        input_tokens: 0,
        output_tokens: 0,
        answer: Err(String::new()),
        hold: None,
        problem: None,
    };
    let r = match result {
        Ok(r) => r,
        Err(e) => {
            out.answer = Err(format!("Google cannot be reached: {e}"));
            return out;
        }
    };
    let said = error_message(&r.body);
    let words = || said.as_ref().map(|m| format!(": {m}")).unwrap_or_default();
    let name = model_name(model);
    let refused_key = || {
        "Google refused the API key: remove this AI model and add it again with a valid key from Google AI Studio"
            .to_owned()
    };
    out.answer = Err(match r.status {
        200 => return answered(&r.body, out),
        // An invalid key has been answered 400 as well as 401.
        400 if said.as_deref().is_some_and(|m| m.contains("API key")) => {
            let p = refused_key();
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        400 => format!("Google refused the question (400){}", words()),
        401 => {
            let p = refused_key();
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        402 => {
            let p = format!("the Google account cannot pay for questions (402){}", words());
            out.hold = Some(HOLD_BILLING);
            out.problem = Some(p.clone());
            p
        }
        403 => {
            let p = format!("Google does not allow this key to ask {name} (403){}", words());
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        404 => {
            let p = format!(
                "Google does not offer {name} ({model}) to this key (404): remove this AI model and add it again with another model"
            );
            out.hold = Some(HOLD_REFUSED);
            out.problem = Some(p.clone());
            p
        }
        413 => "the question is too large for Google (413)".to_owned(),
        429 => {
            out.hold = Some(r.retry_after_ms(now).unwrap_or(HOLD_RATE).clamp(SECOND, HOUR));
            format!("Google asks for fewer questions (429){}", words())
        }
        503 => "Gemini is overloaded (503); ask again later".to_owned(),
        s @ 500..=599 => format!("Google had an error (HTTP {s}); ask again later"),
        s => format!("Google answered HTTP {s}{}", words()),
    });
    out
}

fn answered(body: &[u8], mut out: Got) -> Got {
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        out.answer = Err("Google's answer cannot be read".into());
        return out;
    };
    let u = &v["usageMetadata"];
    let n = |k: &str| u[k].as_u64().unwrap_or(0);
    out.input_tokens = n("promptTokenCount").saturating_add(n("toolUsePromptTokenCount"));
    // Thinking is billed as output.
    out.output_tokens = n("candidatesTokenCount").saturating_add(n("thoughtsTokenCount"));
    if let Some(why) = v["promptFeedback"]["blockReason"].as_str() {
        out.answer = Err(format!("Gemini declined the question ({why})"));
        return out;
    }
    let candidate = &v["candidates"][0];
    let finish = candidate["finishReason"].as_str().unwrap_or_default();
    // Thoughts come as parts of their own: only the rest is the answer.
    let text: Vec<&str> = candidate["content"]["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["thought"] != true)
        .filter_map(|p| p["text"].as_str())
        .collect();
    let text = text.join("").trim().to_owned();
    if text.is_empty() {
        out.answer = Err(match finish {
            "MAX_TOKENS" => format!("Gemini ran out of its {MAX_TOKENS} tokens before it answered"),
            "STOP" | "" => "Gemini's answer had no text".into(),
            why => format!("Gemini declined to answer this question ({why})"),
        });
        return out;
    }
    let long = text.chars().count() > MAX_ANSWER;
    let text = if long {
        let mut t: String = text.chars().take(MAX_ANSWER - 1).collect();
        t.push('…');
        t
    } else {
        text
    };
    out.answer = Ok(Answer {
        text,
        cut: long || finish == "MAX_TOKENS",
    });
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn response(status: u16, body: &str) -> Result<http::Response, String> {
        Ok(http::Response {
            status,
            headers: Vec::new(),
            body: body.as_bytes().to_vec(),
        })
    }

    #[test]
    fn a_question_is_written_as_generate_content_takes_it() {
        let r = request(
            "https://generativelanguage.googleapis.com",
            "AIza-SECRET",
            "gemini-3.5-flash-lite",
            "You answer one question.",
            "Is it warm outside?",
            Duration::from_secs(29),
        );
        assert_eq!(r.method, http::Method::POST);
        assert_eq!(
            r.url,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.5-flash-lite:generateContent"
        );
        assert!(r.private, "the request is shown by its host alone");
        assert_eq!(
            r.headers,
            vec![("x-goog-api-key".to_owned(), "AIza-SECRET".to_owned())]
        );
        let (ct, body) = r.body.clone().unwrap();
        assert_eq!(ct, "application/json");
        let v: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            v["systemInstruction"]["parts"][0]["text"],
            "You answer one question."
        );
        assert_eq!(v["contents"][0]["role"], "user");
        assert_eq!(v["contents"][0]["parts"][0]["text"], "Is it warm outside?");
        assert_eq!(v["generationConfig"]["maxOutputTokens"], 1024);
        assert_eq!(v["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");
        assert!(v["generationConfig"].get("temperature").is_none());
        assert!(!format!("{r:?}").contains("SECRET"));
    }

    #[test]
    fn answers_and_their_tokens_are_read() {
        let body = r#"{"candidates":[{"content":{"role":"model","parts":[
            {"text":"Thinking about it.","thought":true},{"text":" Yes, until "},{"text":"noon. "}]},
            "finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":120,"candidatesTokenCount":9,"thoughtsTokenCount":40,"totalTokenCount":169}}"#;
        let r = read(response(200, body), "gemini-3.5-flash-lite", 0);
        assert_eq!(
            r.answer,
            Ok(Answer {
                text: "Yes, until noon.".into(),
                cut: false
            })
        );
        assert_eq!((r.input_tokens, r.output_tokens), (120, 49));
        let body = r#"{"candidates":[{"content":{"parts":[{"text":"Half"}]},"finishReason":"MAX_TOKENS"}]}"#;
        assert!(read(response(200, body), "m", 0).answer.unwrap().cut);
        let body = r#"{"candidates":[{"content":{"parts":[{"text":"x","thought":true}]},"finishReason":"MAX_TOKENS"}],
            "usageMetadata":{"promptTokenCount":5,"thoughtsTokenCount":1024}}"#;
        let r = read(response(200, body), "m", 0);
        assert!(r.answer.unwrap_err().contains("ran out of its 1024 tokens"));
        assert_eq!(r.output_tokens, 1024, "the tokens spent thinking are counted");
        let body = r#"{"promptFeedback":{"blockReason":"SAFETY"},"usageMetadata":{"promptTokenCount":7}}"#;
        let r = read(response(200, body), "m", 0);
        assert_eq!(r.answer, Err("Gemini declined the question (SAFETY)".into()));
        assert_eq!(r.input_tokens, 7);
        let body = r#"{"candidates":[{"finishReason":"RECITATION"}]}"#;
        assert!(
            read(response(200, body), "m", 0)
                .answer
                .unwrap_err()
                .contains("(RECITATION)")
        );
        let long = format!(
            r#"{{"candidates":[{{"content":{{"parts":[{{"text":"{}"}}]}},"finishReason":"STOP"}}]}}"#,
            "a".repeat(1500)
        );
        let a = read(response(200, &long), "m", 0).answer.unwrap();
        assert_eq!((a.text.chars().count(), a.cut), (MAX_ANSWER, true));
        assert!(read(response(200, "<html>"), "m", 0).answer.is_err());
    }

    #[test]
    fn errors_hold_questions_off_as_they_say() {
        let bad_key = r#"{"error":{"code":400,"message":"API key not valid. Please pass a valid API key.","status":"INVALID_ARGUMENT"}}"#;
        let r = read(response(400, bad_key), "m", 0);
        assert_eq!(r.hold, Some(HOLD_REFUSED));
        assert!(r.problem.unwrap().contains("Google AI Studio"));
        let r = read(
            response(400, r#"{"error":{"message":"Invalid JSON payload"}}"#),
            "m",
            0,
        );
        assert_eq!(
            (r.hold, r.answer),
            (
                None,
                Err("Google refused the question (400): Invalid JSON payload".into())
            )
        );
        for s in [401, 403, 404] {
            let r = read(response(s, "{}"), "gemini-4-carbon", 0);
            assert_eq!(r.hold, Some(HOLD_REFUSED), "{s}");
            assert!(r.problem.is_some());
        }
        assert!(
            read(response(404, "{}"), "gemini-4-carbon", 0)
                .answer
                .unwrap_err()
                .contains("Gemini 4 Carbon (gemini-4-carbon)")
        );
        let r = read(response(429, r#"{"error":{"message":"Quota exceeded"}}"#), "m", 0);
        assert_eq!(r.hold, Some(HOLD_RATE));
        assert!(r.answer.unwrap_err().contains("Quota exceeded"));
        for s in [500, 503, 504] {
            let r = read(response(s, ""), "m", 0);
            assert_eq!((r.hold, r.problem), (None, None), "{s}");
            assert!(r.answer.unwrap_err().contains("ask again later"));
        }
        assert!(
            read(Err("timed out".into()), "m", 0)
                .answer
                .unwrap_err()
                .contains("Google cannot be reached")
        );
    }
}
