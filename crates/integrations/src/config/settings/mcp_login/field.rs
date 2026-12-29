use super::{identifier, safe_form_label, Answers, Deserialize, Error, Value};

pub(super) const MAX_INPUT: usize = 2048;

/// A non-secret selector. The host can only display bounded public labels.
/// No endpoint, header or saved account value is interpolated into a form.
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct McpLoginField {
    pub(super) key: String,
    #[serde(rename = "type")]
    kind: String,
    title: Option<String>,
    description: Option<String>,
    #[serde(default)]
    pub(super) hidden: bool,
    #[serde(default)]
    required: bool,
    #[serde(default)]
    custom: bool,
    #[serde(default)]
    options: Vec<String>,
    pub(super) default: Option<Value>,
    #[serde(default)]
    when: Answers,
    minimum: Option<i64>,
    maximum: Option<i64>,
    min_length: Option<usize>,
    max_length: Option<usize>,
}

impl McpLoginField {
    /// Name or configured public heading.
    pub fn title(&self) -> &str {
        self.title.as_deref().unwrap_or(&self.key)
    }
    /// Optional public guidance.
    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }
    /// Available choices for strings or lists.
    pub fn options(&self) -> &[String] {
        &self.options
    }
    /// Only bounded multi-select fields with a closed set of labels can
    /// be rendered as checkboxes. Keep other values on the private editor.
    pub fn has_checklist(&self) -> bool {
        self.kind == "multiselect" && !self.custom && !self.options.is_empty()
    }
    /// Visible single-choice fields may offer these public candidates
    /// alongside the private text editor. Never include the saved default.
    pub fn single_choices(&self) -> Vec<&str> {
        if self.hidden || self.custom {
            return Vec::new();
        }
        match self.kind.as_str() {
            "boolean" => vec!["false", "true"],
            "string" => self.options.iter().map(String::as_str).collect(),
            _ => Vec::new(),
        }
    }
    /// Whether submission needs a nonempty value.
    pub fn required(&self) -> bool {
        self.required
    }
    /// Enter accepts a configured default, without printing it.
    pub fn has_default(&self) -> bool {
        self.default.is_some()
    }
    /// Compact input guidance for local prompts.
    pub fn hint(&self) -> &'static str {
        match self.kind.as_str() {
            "integer" => "Whole number",
            "boolean" => "true or false",
            "string" => "Text",
            _ => "JSON array of choices",
        }
    }

    pub(super) fn validate(&mut self, previous: &[Self]) -> Result<(), Error> {
        let options = &self.options;
        if !identifier(&self.key)
            || !identifier(&self.kind)
            || self.kind == "external"
            || !safe_form_label(self.title(), 64)
            || self
                .description
                .as_deref()
                .is_some_and(|s| !safe_form_label(s, 128))
            || previous
                .iter()
                .any(|f| f.key.eq_ignore_ascii_case(&self.key))
            || options.len() > 16
            || options
                .iter()
                .enumerate()
                .any(|(i, s)| !identifier(s) || options[..i].contains(s))
            || (self.minimum.is_some() || self.maximum.is_some()) && self.kind != "integer"
            || self.minimum.zip(self.maximum).is_some_and(|(a, b)| a > b)
            || (self.min_length.is_some() || self.max_length.is_some()) && self.kind != "string"
            || self.max_length.unwrap_or(128) > 128
            || self.min_length.unwrap_or(0) > self.max_length.unwrap_or(128)
            || matches!(self.kind.as_str(), "integer" | "boolean")
                && (!options.is_empty() || self.custom)
            || !matches!(self.kind.as_str(), "string" | "multiselect") && !options.is_empty()
        {
            return Err(Error::Configuration);
        }
        for (key, expected) in &mut self.when {
            let earlier = previous
                .iter()
                .find(|f| f.key == *key)
                .ok_or(Error::Configuration)?;
            *expected = earlier
                .checked(Some(expected.take()))
                .ok()
                .flatten()
                .ok_or(Error::Configuration)?;
        }
        if let Some(value) = self.default.take() {
            self.default = self.checked(Some(value))?;
        }
        Ok(())
    }

    pub(super) fn active(&self, answers: &Answers) -> bool {
        self.when
            .iter()
            .all(|(name, value)| answers.get(name) == Some(value))
    }

    pub(super) fn parse(&self, text: &str) -> Result<Option<Value>, Error> {
        if text.len() > MAX_INPUT {
            return Err(Error::Invalid);
        }
        if self.kind == "string" {
            return Ok((!text.is_empty()).then(|| Value::String(text.to_owned())));
        }
        serde_json::from_str(text)
            .map(Some)
            .map_err(|_| Error::Json)
    }

    /// Check one editor value. A blank prompt accepts its default, or skips
    /// an optional field. Command-line selections must always be explicit.
    pub fn check_input(&self, raw: Option<&str>) -> Result<(), Error> {
        let value = match raw {
            Some(s) => self.parse(s)?,
            None => self.default.clone(),
        };
        self.checked(value).map(|_| ())
    }

    fn accepts(&self, s: &str) -> bool {
        self.custom || self.options.iter().any(|option| option == s)
    }

    pub(super) fn checked(&self, mut input: Option<Value>) -> Result<Option<Value>, Error> {
        let Some(value) = &mut input else {
            return if self.required {
                Err(Error::Required)
            } else {
                Ok(None)
            };
        };
        match self.kind.as_str() {
            "boolean" => {
                if !value.is_boolean() {
                    return Err(Error::Invalid);
                }
            }
            "integer" => {
                let n = value.as_i64().ok_or(Error::Invalid)?;
                if self.minimum.is_some_and(|min| n < min)
                    || self.maximum.is_some_and(|max| n > max)
                {
                    return Err(Error::Invalid);
                }
            }
            "string" => {
                let s = value.as_str().ok_or(Error::Invalid)?;
                if s.is_empty() && self.required {
                    return Err(Error::Required);
                }
                if !safe_form_label(s, self.max_length.unwrap_or(128))
                    || s.chars().count() < self.min_length.unwrap_or(0)
                {
                    return Err(Error::Invalid);
                }
                if !self.options.is_empty() && !self.accepts(s) {
                    return Err(Error::Choice);
                }
            }
            _ => {
                // Forward-compatible field types can only be selections.
                // Unknown controls have no authorized custom input by default.
                let items = value.as_array_mut().ok_or(Error::Selections)?;
                if self.required && items.is_empty() {
                    return Err(Error::Required);
                }
                if items.len() > 16 {
                    return Err(Error::Selections);
                }
                for item in items.iter() {
                    let item = item
                        .as_str()
                        .filter(|s| identifier(s))
                        .ok_or(Error::Selections)?;
                    if !self.accepts(item) {
                        return Err(Error::Choice);
                    }
                }
                items.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                if items.windows(2).any(|items| items[0] == items[1]) {
                    return Err(Error::Selections);
                }
            }
        }
        Ok(input)
    }
}
