//! Adapted from Lantern ai/{router,reasoning}.rs (MIT, see LICENSE-Lantern).
use super::*;

/// The level that turns thinking off.
pub const LEVEL_OFF: &str = "none";
/// The level that turns thinking on, for models without finer levels.
pub const LEVEL_ON: &str = "on";

/// One entry of a service's model list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub name: Option<String>,
    /// Thinking levels, lowest first. `None` when they are unknown, empty when the model has none.
    pub levels: Option<Vec<String>>,
}

impl AiClient {
    /// Lists the models of the service. Sends no text. [`Failure::Request`],
    /// [`Failure::NotFound`] and [`Failure::Response`] mean that the service has no list that Harper can read.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, Error> {
        let mut url = self.service.endpoint("models");
        if self.service.provider == Provider::Anthropic {
            // Anthropic lists only 20 models unless asked for more.
            url.push_str("?limit=1000");
        }
        let value = self.get(url).await.map_err(|e| self.error(e))?;
        let models = parse_models(&value);
        if models.is_empty() {
            return Err(self.error(Failure::Response));
        }
        Ok(models)
    }

    /// Asks a model server on this computer for the levels of the selected model, because its
    /// model list does not name them.
    pub async fn local_levels(&self) -> Option<Vec<String>> {
        if !self.service.is_local() {
            return None;
        }
        if let Ok(value) = self.ollama_model().await
            && let Some(levels) = ollama_levels(&value)
        {
            return Some(levels);
        }
        let list = self.get(self.service.at_root("api/v1/models")).await.ok()?;
        lm_studio_levels(&list, &self.model)
    }

    /// Whether a model server on this computer runs the selected model on another one. An error
    /// means that it is not known.
    pub async fn runs_elsewhere(&self) -> Result<bool, Error> {
        if names_cloud_model(&self.model) {
            return Ok(true);
        }
        if !self.service.is_local() {
            return Ok(false);
        }
        match self.ollama_model().await {
            Ok(value) => Ok(names_remote(&value)),
            // Not Ollama, or Ollama without this model. Another relay cannot be noticed here.
            Err(Failure::NotFound | Failure::Request) => Ok(false),
            Err(error) => Err(self.error(error)),
        }
    }

    /// Makes a server on this computer load the selected model. Sends no text of the user, and
    /// waits for longer than [`Self::answer_within`] allows.
    pub async fn load_model(&self) -> Result<(), Error> {
        let (path, _) = self.body("", "", None);
        let body = json!({
            "model": self.model, "max_tokens": 1,
            "messages": [{"role": "user", "content": "Hi"}]
        });
        let request = http_client(&self.service)
            .map(|http| http.post(self.service.endpoint(path)).json(&body));
        match request {
            Ok(request) => self.limited(request).await,
            Err(error) => Err(error),
        }
        .map(drop)
        .map_err(|e| self.error(e))
    }

    async fn ollama_model(&self) -> Result<Value, Failure> {
        let request = http_client(&self.service)?
            .post(self.service.at_root("api/show"))
            .json(&json!({ "model": self.model }));
        self.limited(request).await
    }

    async fn get(&self, url: String) -> Result<Value, Failure> {
        self.limited(http_client(&self.service)?.get(url)).await
    }
}

/// Ollama names the server of a model that is not on this computer.
fn names_remote(value: &Value) -> bool {
    ["remote_host", "remote_model"]
        .iter()
        .any(|key| !value[*key].is_null() && value[*key] != "")
}

fn parse_models(value: &Value) -> Vec<ModelInfo> {
    let list = value["data"]
        .as_array()
        .or_else(|| value["models"].as_array());
    let mut models: Vec<ModelInfo> = Vec::new();
    for item in list.into_iter().flatten().take(2000) {
        let Some(raw) = item["id"].as_str().or_else(|| item["name"].as_str()) else {
            continue;
        };
        let id = raw.trim();
        let id = id.strip_prefix("models/").unwrap_or(id);
        if id.is_empty()
            || id.len() > 256
            || id.chars().any(char::is_control)
            || models.iter().any(|model| model.id == id)
        {
            continue;
        }
        let name = ["display_name", "displayName", "name"]
            .iter()
            .find_map(|key| item[*key].as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty() && *name != raw.trim() && name.len() <= 256);
        models.push(ModelInfo {
            id: id.to_owned(),
            name: name.map(str::to_owned),
            levels: listed_levels(item).or_else(|| known_levels(id)),
        });
    }
    models
}

/// The levels that a service's model list names for one model.
fn listed_levels(item: &Value) -> Option<Vec<String>> {
    // Anthropic: https://platform.claude.com/docs/en/api/http/models/list
    let effort = &item["capabilities"]["effort"];
    if let Some(supported) = effort["supported"].as_bool() {
        if !supported {
            return Some(Vec::new());
        }
        let off = &item["capabilities"]["thinking"]["types"]["disabled"]["supported"];
        let levels = ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .filter(|level| effort[*level]["supported"] == true);
        return Some(collect_levels(off == true, levels));
    }
    // DeepSeek leaves out `none`: https://api-docs.deepseek.com/api/list-models
    if let Some(levels) = item["effort"]["supported_levels"].as_array() {
        return Some(collect_levels(
            true,
            levels.iter().filter_map(Value::as_str),
        ));
    }
    // OpenRouter lists the highest level first; `null` means that it does not say:
    // https://openrouter.ai/docs/client-sdks/typescript/models/modelreasoning
    let reasoning = &item["reasoning"];
    if let Some(levels) = reasoning["supported_efforts"].as_array() {
        return Some(collect_levels(
            reasoning["mandatory"] == false,
            levels.iter().rev().filter_map(Value::as_str),
        ));
    }
    None
}

/// Levels of OpenAI models, whose list does not name them. Only what Chat Completions takes
/// according to https://developers.openai.com/api/docs/models (2026-12-22).
fn known_levels(id: &str) -> Option<Vec<String>> {
    let id = id.strip_prefix("openai/").unwrap_or(id);
    let (off, levels): (bool, &[&str]) = match limits::undated(id) {
        "gpt-6.3-astra" | "gpt-6.2-sol" => (false, &["low", "medium", "high", "xhigh"]),
        "gpt-6.1-terra" | "gpt-6-luna" => (true, &["low", "medium", "high", "xhigh", "max"]),
        _ => return None,
    };
    Some(collect_levels(off, levels.iter().copied()))
}

/// https://docs.ollama.com/api-reference/show-model-details
fn ollama_levels(value: &Value) -> Option<Vec<String>> {
    let Some(values) = value["thinking"]["values"].as_array() else {
        // Ollama does not name the values for every model that thinks (seen with Qwen3.5).
        let thinks = value["capabilities"]
            .as_array()?
            .contains(&"thinking".into());
        let levels = [LEVEL_OFF, LEVEL_ON].map(str::to_owned);
        return Some(if thinks { levels.into() } else { Vec::new() });
    };
    let levels = values.iter().filter_map(|value| match value {
        Value::Bool(true) => Some(LEVEL_ON),
        value => value.as_str(),
    });
    Some(adjustable(collect_levels(
        values.contains(&Value::Bool(false)),
        levels,
    )))
}

/// https://lmstudio.ai/docs/developer/rest/list
fn lm_studio_levels(value: &Value, model: &str) -> Option<Vec<String>> {
    let item = value["models"]
        .as_array()?
        .iter()
        .find(|item| item["key"] == model)?;
    let options = item["capabilities"]["reasoning"]["allowed_options"].as_array()?;
    let levels = options.iter().filter_map(Value::as_str);
    Some(adjustable(collect_levels(
        options.iter().any(|option| option == "off"),
        levels.filter(|level| *level != "off"),
    )))
}

/// A single level leaves nothing to choose.
fn adjustable(levels: Vec<String>) -> Vec<String> {
    if levels.len() > 1 { levels } else { Vec::new() }
}

fn collect_levels<'a>(off: bool, levels: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut result: Vec<String> = Vec::new();
    for level in off.then_some(LEVEL_OFF).into_iter().chain(levels) {
        if is_level(level) && !result.iter().any(|known| known == level) {
            result.push(level.to_owned());
        }
    }
    result
}

/// Whether `level` has the form of a level name.
pub fn is_level(level: &str) -> bool {
    (1..=32).contains(&level.len())
        && level
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether an error answer blames the thinking level. The answer may quote the request, and so
/// the user's text: quoted parts are skipped, and nothing of it is kept.
pub fn blames_level(answer: &[u8]) -> bool {
    match serde_json::from_slice(answer) {
        Ok(value) => names_level(&value),
        Err(_) => names_level(&String::from_utf8_lossy(answer).into()),
    }
}

fn names_level(value: &Value) -> bool {
    match value {
        Value::String(text) => {
            let text = text.to_ascii_lowercase();
            !text.contains("\"messages\"")
                && [
                    "reasoning_effort",
                    "reasoning.effort",
                    "output_config",
                    "effort parameter",
                    "thinking.type",
                    "does not support thinking",
                ]
                .iter()
                .any(|name| text.contains(name))
        }
        Value::Array(items) => items.iter().any(names_level),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            !matches!(key.as_str(), "input" | "body" | "request") && names_level(value)
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(item: Value) -> Option<Vec<String>> {
        parse_models(&json!({ "data": [item] })).remove(0).levels
    }

    fn some(levels: &[&str]) -> Option<Vec<String>> {
        Some(levels.iter().map(|level| (*level).to_owned()).collect())
    }

    #[test]
    fn services_name_their_levels() {
        let yes = json!({"supported": true});
        let no = json!({"supported": false});
        for (item, expected) in [
            (
                json!({"id":"a","capabilities":{
                    "effort":{"supported":true,"low":yes,"medium":yes,"high":yes,"xhigh":no,"max":yes},
                    "thinking":{"types":{"disabled":yes}}}}),
                some(&["none", "low", "medium", "high", "max"]),
            ),
            (
                json!({"id":"a","capabilities":{
                    "effort":{"supported":true,"low":yes,"high":yes},
                    "thinking":{"types":{"disabled":no}}}}),
                some(&["low", "high"]),
            ),
            (
                json!({"id":"a","capabilities":{"effort":no,"thinking":{"types":{"disabled":yes}}}}),
                some(&[]),
            ),
            (
                json!({"id":"a","effort":{"supported_levels":["low","high","max"],"default_level":"high"}}),
                some(&["none", "low", "high", "max"]),
            ),
            (
                json!({"id":"a","reasoning":{"mandatory":true,"supported_efforts":["high","low"]}}),
                some(&["low", "high"]),
            ),
            (
                json!({"id":"a","reasoning":{"mandatory":false,"supported_efforts":["high","none","bad level"]}}),
                some(&["none", "high"]),
            ),
            (
                json!({"id":"a","reasoning":{"mandatory":false,"supported_efforts":null}}),
                None,
            ),
            (
                json!({"id":"openai/gpt-6-luna-2026-10-01"}),
                some(&["none", "low", "medium", "high", "xhigh", "max"]),
            ),
            (json!({"id":"gpt-4o"}), None),
        ] {
            assert_eq!(levels(item.clone()), expected, "{item}");
        }
    }

    #[test]
    fn local_servers_name_their_levels() {
        for (values, expected) in [
            (json!([false, true]), some(&["none", "on"])),
            (json!(["low", "high"]), some(&["low", "high"])),
            (json!([false]), some(&[])),
            (Value::Null, None),
        ] {
            assert_eq!(
                ollama_levels(&json!({"thinking":{"values":values}})),
                expected
            );
        }
        for (capabilities, expected) in [
            (json!(["completion", "thinking"]), some(&["none", "on"])),
            (json!(["completion"]), some(&[])),
        ] {
            let model = json!({"capabilities": capabilities, "thinking": null});
            assert_eq!(ollama_levels(&model), expected);
        }
        let list = json!({"models":[
            {"key":"toggle","capabilities":{"reasoning":{"allowed_options":["off","on"]}}},
            {"key":"always","capabilities":{"reasoning":{"allowed_options":["on"]}}},
            {"key":"plain","capabilities":{}}
        ]});
        assert_eq!(lm_studio_levels(&list, "toggle"), some(&["none", "on"]));
        assert_eq!(lm_studio_levels(&list, "always"), some(&[]));
        assert_eq!(lm_studio_levels(&list, "plain"), None);
        assert_eq!(lm_studio_levels(&list, "missing"), None);
    }

    #[test]
    fn only_errors_about_the_level_blame_it() {
        for answer in [
            r#"{"error":{"message":"Unsupported value","param":"reasoning_effort"}}"#,
            r#"{"error":{"message":"This model does not support the effort parameter."}}"#,
            r#"{"detail":[{"loc":["body","reasoning_effort"],"msg":"Extra inputs"}]}"#,
            "reasoning_effort is not supported",
        ] {
            assert!(blames_level(answer.as_bytes()), "{answer}");
        }
        for answer in [
            r#"{"error":"model my-thinking not found"}"#,
            r#"{"error":"bad text: I was thinking about the effort and reasoning."}"#,
            r#"{"detail":[{"loc":["body","model"],"input":{"reasoning_effort":"low"}}]}"#,
            r#"bad request: {"messages":[],"reasoning_effort":"low"}"#,
        ] {
            assert!(!blames_level(answer.as_bytes()), "{answer}");
        }
    }

    #[test]
    fn model_names_are_cleaned() {
        let models = parse_models(&json!({"data":[
            {"id":" claude-haiku-5-5 ","display_name":"Claude Haiku 5.5"},
            {"id":"claude-haiku-5-5"},
            {"id":"models/gemini","name":"models/gemini"},
            {"id":"bad\nname"},
            {"id":""},
            {"other":1}
        ]}));
        let names: Vec<_> = models
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("claude-haiku-5-5", Some("Claude Haiku 5.5")),
                ("gemini", None)
            ]
        );
    }
}
