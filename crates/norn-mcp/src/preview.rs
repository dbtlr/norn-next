//! The one read-only tool that reviews any write.
//!
//! **It adds a name and nothing else.** A preview carries the write tool's own
//! arguments as the bytes they arrived as, and runs that tool's verb in its
//! preview mode. The write tool advertises the arguments, so this one points to
//! it instead of repeating every schema.
use norn_wire::{AnswerForm, Verb};
use serde_json::json;
use serde_json::value::RawValue;

use crate::message::{is_object, members};
use crate::{Answer, Reply, Target, Tool, ToolRoute, answer_field};

pub(super) const NAME: &str = "preview";

/// A preview call read: the write it reviews, how much to answer where the
/// caller said, and the write tool's arguments.
pub(super) struct Preview<'a> {
    pub(super) verb: Verb,
    pub(super) answer: Option<AnswerForm>,
    pub(super) arguments: &'a [u8],
}

/// The tool, reviewing the writes named in `actions`.
pub(super) fn tool(actions: &[&str]) -> Tool {
    Tool::new(
        NAME.into(),
        "Review a change before it is written. This writes nothing. Name a write tool in \
         `action` and give that tool's own arguments in `arguments`, e.g. \
         `{\"action\":\"move\",\"arguments\":{\"vault\":{\"by\":\"name\",\"name\":\"notes\"},\
         \"from\":\"a.md\",\"to\":\"b.md\"}}`. Read every change and warning in \
         `structuredContent.report.review`. Once the user approves, send the write tool the same \
         arguments with the review's `approval` as `approve`. A review without an `approval` \
         cannot be applied: change the request and preview again. Set `answer` to `full` for \
         the resolved plan and forecast, with the approval in `structuredContent.report.approval`."
            .into(),
        json!({
            "type":"object",
            "properties":{
                "action":{"enum":actions},
                "arguments":{
                    "type":"object",
                    "description":"The arguments of the tool `action` names, as its own schema describes them, without `approve`."
                },
                "answer":answer_field()
            },
            "required":["action","arguments"],
            "additionalProperties":false,
        }),
        Target::Preview,
    )
}

/// Read a preview's own arguments, or answer what is wrong with them.
pub(super) fn read<'a>(
    reply: &Reply,
    tools: &[ToolRoute],
    arguments: &'a [u8],
) -> Result<Preview<'a>, Answer> {
    let (mut action, mut inner, mut answer) = (None, None, None);
    let (mut twice, mut stray) = (None, None);
    let read = members(arguments, |key, value| {
        let slot = match key {
            "action" => &mut action,
            "arguments" => &mut inner,
            "answer" => &mut answer,
            _ => {
                stray.get_or_insert_with(|| key.to_owned());
                return;
            }
        };
        if slot.replace(value).is_some() {
            twice.get_or_insert_with(|| key.to_owned());
        }
    });
    if read.is_err() {
        return Err(reply.bad_request("`preview` takes one object of arguments".into()));
    }
    let named: Option<String> = action.and_then(text);
    let verb = named.and_then(|name| writers(tools).find(|verb| verb.as_str() == name));
    let Some(verb) = verb else {
        let choices: Vec<_> = writers(tools).map(|verb| verb.as_str()).collect();
        return Err(reply.bad_request(format!(
            "`action` must name the write tool to preview, one of {}; nothing was dispatched",
            choices.join(", ")
        )));
    };
    let wrong = |problem: String| Err(reply.bad_preview(verb, &problem));
    if let Some(key) = twice {
        return wrong(format!("`{key}` is given twice"));
    }
    if let Some(key) = stray {
        return wrong(format!(
            "`{key}` is no field of `preview`: put `{verb}`'s own arguments inside `arguments`"
        ));
    }
    let Some(inner) = inner.filter(|inner| is_object(inner)) else {
        return wrong(format!(
            "`arguments` must be an object that holds `{verb}`'s own arguments"
        ));
    };
    let answer = match answer.map(|raw| serde_json::from_str::<AnswerForm>(raw.get())) {
        None => None,
        Some(Ok(form)) => Some(form),
        Some(Err(_)) => return wrong("`answer` must be `short` or `full`".into()),
    };
    Ok(Preview {
        verb,
        answer,
        arguments: inner.get().as_bytes(),
    })
}

/// The served verbs a preview can review.
fn writers(tools: &[ToolRoute]) -> impl Iterator<Item = Verb> + '_ {
    tools.iter().filter_map(|tool| match tool.target {
        Target::Wire {
            verb,
            mode: Some(_),
        } => Some(verb),
        _ => None,
    })
}

fn text(raw: &RawValue) -> Option<String> {
    serde_json::from_str(raw.get()).ok()
}
