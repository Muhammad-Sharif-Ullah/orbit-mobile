//! Turning flow-level selectors (with `${...}`) into concrete [`orbit_core::Selector`]s.

use orbit_core::{Selector, TextMatch};

use crate::ast::{SelectorSpec, TextMode, TextSpec};
use crate::eval::{EvalError, Scope};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    #[error(transparent)]
    Eval(#[from] EvalError),
    #[error("invalid regex {pattern:?}: {message}")]
    Regex { pattern: String, message: String },
}

fn text(spec: &Option<TextSpec>, scope: &Scope) -> Result<Option<TextMatch>, ResolveError> {
    let Some(spec) = spec else {
        return Ok(None);
    };
    let value = scope.render(&spec.value)?;
    Ok(Some(match spec.mode {
        TextMode::Exact => TextMatch::Exact(value),
        TextMode::Contains => TextMatch::Contains(value),
        TextMode::Regex => {
            TextMatch::regex(&value).map_err(|message| ResolveError::Regex { pattern: value.clone(), message })?
        }
    }))
}

/// Fill in variables and compile regexes.
pub fn resolve(spec: &SelectorSpec, scope: &Scope) -> Result<Selector, ResolveError> {
    Ok(Selector {
        id: text(&spec.id, scope)?,
        text: text(&spec.text, scope)?,
        desc: text(&spec.desc, scope)?,
        class: text(&spec.class, scope)?,
        label: text(&spec.label, scope)?,
        index: spec.index,
        enabled: spec.enabled,
        checked: spec.checked,
        focused: spec.focused,
        selected: spec.selected,
        clickable: spec.clickable,
        relations: spec
            .relations
            .iter()
            .map(|(r, s)| Ok((*r, resolve(s, scope)?)))
            .collect::<Result<_, ResolveError>>()?,
        point: spec.point,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::template::Template;

    #[test]
    fn resolves_templates_inside_selectors() {
        let mut scope = Scope::default();
        scope.vars.insert("who".into(), crate::eval::Value::Str("Alice".into()));
        let spec = SelectorSpec {
            text: Some(TextSpec { mode: TextMode::Regex, value: Template::parse("^Hi ${who}$").unwrap() }),
            ..Default::default()
        };
        let sel = resolve(&spec, &scope).unwrap();
        assert!(sel.text.unwrap().is_match("Hi Alice"));
    }
}
