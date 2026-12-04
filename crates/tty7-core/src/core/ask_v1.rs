//! Shared question and answer rules for the pane-local ask/1 endpoint.
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    Pi,
    ClaudeCode,
    Codex,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    #[default]
    Form,
    Document,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Ask {
    pub agent: Agent,
    #[serde(default)]
    pub mode: Mode,
    #[serde(default)]
    pub deadline_at: Option<u64>,
    #[serde(default = "yes")]
    pub blocking: bool,
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Question {
    pub question: String,
    #[serde(default)]
    pub header: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub options: Vec<Choice>,
    #[serde(default)]
    pub multi_select: bool,
    #[serde(default = "yes")]
    pub allow_free_text: bool,
    #[serde(default)]
    pub recommended: Vec<usize>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Choice {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub preview: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Answer {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn yes() -> bool {
    true
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn indexes_valid(indexes: &[usize], q: &Question) -> bool {
    (q.multi_select || indexes.len() <= 1)
        && indexes
            .iter()
            .enumerate()
            .all(|(i, n)| *n < q.options.len() && !indexes[..i].contains(n))
}

impl Ask {
    pub fn is_pi(&self) -> bool {
        matches!(self.agent, Agent::Pi)
    }
    pub fn partial(&self) -> bool {
        self.is_pi() && self.mode == Mode::Form
    }
    pub fn expired(&self) -> bool {
        self.deadline_at.is_some_and(|at| now_ms() >= at)
    }

    pub fn valid(&self) -> bool {
        (1..=12).contains(&self.questions.len())
            && (self.blocking || matches!(self.agent, Agent::Codex))
            && self
                .deadline_at
                .is_none_or(|at| (1..=(1u64 << 53) - 1).contains(&at))
            && (self.mode == Mode::Form
                || (self.is_pi() && self.questions.len() == 1 && {
                    let q = &self.questions[0];
                    !q.preview.trim().is_empty()
                        && !q.options.is_empty()
                        && !q.multi_select
                        && !q.allow_free_text
                }))
            && self.questions.iter().all(|q| {
                !q.question.trim().is_empty()
                    && q.options.len() <= 12
                    && (!q.options.is_empty() || q.allow_free_text)
                    && (!matches!(self.agent, Agent::Codex) || !q.multi_select)
                    && (self.is_pi() || q.recommended.is_empty())
                    && indexes_valid(&q.recommended, q)
                    && q.options.iter().enumerate().all(|(i, o)| {
                        !o.label.trim().is_empty()
                            && q.options[..i].iter().all(|other| other.label != o.label)
                    })
            })
    }

    pub fn valid_answer(&self, answers: &[Answer], note: Option<&str>) -> bool {
        answers.len() == self.questions.len()
            && (self.is_pi() || note.is_none())
            && answers.iter().zip(&self.questions).all(|(a, q)| {
                if a.choices.is_empty() && a.text.is_none() {
                    return self.partial() && a.note.is_none();
                }
                (self.is_pi() || a.note.is_none())
                    && indexes_valid(&a.choices, q)
                    && a.text.as_ref().is_none_or(|text| {
                        q.allow_free_text
                            && !text.trim().is_empty()
                            && (a.choices.is_empty() || (self.is_pi() && q.multi_select))
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_invalid_indexes_and_preserves_pi_multi_text() {
        let mut ask: Ask = serde_json::from_str(r#"{"agent":"pi","questions":[{"question":"Checks?","multiSelect":true,"options":[{"label":"Unit"},{"label":"UI"}]}]}"#).unwrap();
        let mut answer = Answer {
            choices: vec![0],
            text: Some("and smoke".into()),
            note: Some("Linux".into()),
        };
        assert!(ask.valid_answer(&[answer.clone()], Some("global")));
        answer.choices = vec![0, 0];
        assert!(!ask.valid_answer(&[answer.clone()], None));
        answer.choices = vec![2];
        assert!(!ask.valid_answer(&[answer.clone()], None));
        answer.choices = vec![0];
        ask.agent = Agent::ClaudeCode;
        assert!(!ask.valid_answer(&[answer.clone()], None));
        answer.text = None;
        answer.note = None;
        assert!(ask.valid_answer(&[answer], None));
        assert!(!ask.valid_answer(&[], None));
    }

    #[test]
    fn document_requires_explicit_shape_and_disallows_partial() {
        let mut ask: Ask = serde_json::from_str(r##"{"agent":"pi","mode":"document","questions":[{"question":"Next?","preview":"# Plan","allowFreeText":false,"options":[{"label":"Continue"}]}]}"##).unwrap();
        assert!(ask.valid());
        assert!(!ask.partial());
        assert!(!ask.valid_answer(&[Answer::default()], None));
        ask.questions[0].allow_free_text = true;
        assert!(!ask.valid());
        ask.mode = Mode::Form;
        assert!(ask.valid());
        assert!(ask.partial());
    }

    #[test]
    fn validates_agent_rules_and_partial_answers() {
        let mut ask: Ask = serde_json::from_str(r#"{"type":"ask","agent":"pi","questions":[{"question":"Format?","options":[{"label":"Markdown"}],"recommended":[0]}]}"#).unwrap();
        assert!(ask.valid());
        assert!(ask.valid_answer(&[Answer::default()], None));
        ask.agent = Agent::Codex;
        assert!(!ask.valid());
        ask.questions[0].recommended.clear();
        ask.questions[0].allow_free_text = false;
        assert!(ask.valid());
        assert!(!ask.valid_answer(&[Answer::default()], None));
        assert!(!ask.valid_answer(
            &[Answer {
                text: Some("plain".into()),
                ..Answer::default()
            }],
            None
        ));
        assert!(ask.valid_answer(
            &[Answer {
                choices: vec![0],
                ..Answer::default()
            }],
            None
        ));
    }
}
