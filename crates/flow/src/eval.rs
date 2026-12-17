//! Variables and expressions.
//!
//! Lookup order for a plain name in `${name}`: flow variables (`set`, `for_each`, scripts), then
//! the current data row, then env. Namespaces make it explicit: `${vars.x}`, `${row.email}`,
//! `${env.USER}`. Anything that is not a plain name is a rhai expression (feature `script`),
//! evaluated in a sandbox: no file system, no network, no modules, and an operation limit so a
//! runaway loop in a flow cannot hang a run.

use std::collections::BTreeMap;
use std::fmt;

use crate::template::{Part, Template, is_var_path};

/// A variable's value.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    List(Vec<Value>),
}

impl Value {
    /// Truthiness for conditions: false, null, 0, "" and "false" are false.
    pub fn truthy(&self) -> bool {
        match self {
            Value::Null => false,
            Value::Bool(b) => *b,
            Value::Int(i) => *i != 0,
            Value::Float(f) => *f != 0.0,
            Value::Str(s) => !s.is_empty() && s != "false",
            Value::List(l) => !l.is_empty(),
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Null => Ok(()),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{x}"),
            Value::Str(s) => f.write_str(s),
            Value::List(l) => {
                let parts: Vec<String> = l.iter().map(ToString::to_string).collect();
                f.write_str(&parts.join(","))
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    #[error("undefined variable `{name}`{}", known_hint(.known))]
    Undefined { name: String, known: Vec<String> },
    #[error("expression `{expr}` failed: {message}")]
    Expr { expr: String, message: String },
    #[error("expressions need Orbit's `script` feature; only plain variable names work in this build (`{0}`)")]
    ScriptDisabled(String),
}

fn known_hint(known: &[String]) -> String {
    if known.is_empty() { String::new() } else { format!(" (defined: {})", known.join(", ")) }
}

/// All variables visible to one running flow.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub env: BTreeMap<String, String>,
    pub row: Option<BTreeMap<String, String>>,
    pub vars: BTreeMap<String, Value>,
    /// `android` or `ios`, exposed to expressions as `platform`.
    pub platform: String,
}

impl Scope {
    pub fn lookup(&self, path: &str) -> Option<Value> {
        if let Some(rest) = path.strip_prefix("env.") {
            return self.env.get(rest).map(|s| Value::Str(s.clone()));
        }
        if let Some(rest) = path.strip_prefix("row.") {
            return self.row.as_ref().and_then(|r| r.get(rest)).map(|s| Value::Str(s.clone()));
        }
        if let Some(rest) = path.strip_prefix("vars.") {
            return self.vars.get(rest).cloned();
        }
        if path == "platform" {
            return Some(Value::Str(self.platform.clone()));
        }
        self.vars
            .get(path)
            .cloned()
            .or_else(|| self.row.as_ref().and_then(|r| r.get(path)).map(|s| Value::Str(s.clone())))
            .or_else(|| self.env.get(path).map(|s| Value::Str(s.clone())))
    }

    fn known(&self) -> Vec<String> {
        let mut k: Vec<String> = self.vars.keys().cloned().collect();
        if let Some(r) = &self.row {
            k.extend(r.keys().map(|c| format!("row.{c}")));
        }
        k.extend(self.env.keys().map(|e| format!("env.{e}")));
        k
    }

    /// Evaluate one `${...}` body.
    pub fn eval(&self, expr: &str) -> Result<Value, EvalError> {
        if is_var_path(expr) {
            return self
                .lookup(expr)
                .ok_or_else(|| EvalError::Undefined { name: expr.to_string(), known: self.known() });
        }
        script::eval(self, expr)
    }

    pub fn eval_bool(&self, expr: &str) -> Result<bool, EvalError> {
        Ok(self.eval(expr)?.truthy())
    }

    /// Fill in a template.
    pub fn render(&self, t: &Template) -> Result<String, EvalError> {
        let mut out = String::new();
        for p in &t.parts {
            match p {
                Part::Lit(s) => out.push_str(s),
                Part::Expr(e) => out.push_str(&self.eval(e)?.to_string()),
            }
        }
        Ok(out)
    }

    /// Run a script block. Variables it assigns at top level become flow variables.
    /// Returns what it printed.
    pub fn run_script(&mut self, src: &str) -> Result<Vec<String>, EvalError> {
        script::run(self, src)
    }
}

/// Parse an expression without running it.
pub fn check_syntax(expr: &str) -> Result<(), String> {
    if is_var_path(expr) {
        return Ok(());
    }
    script::check(expr)
}

#[cfg(feature = "script")]
mod script {
    use std::sync::{Arc, Mutex};

    use rhai::packages::Package;
    use rhai::{Dynamic, Engine, Map};

    use super::{EvalError, Scope, Value};

    fn engine(prints: Option<Arc<Mutex<Vec<String>>>>) -> Engine {
        let mut e = Engine::new_raw();
        e.register_global_module(rhai::packages::StandardPackage::new().as_shared_module());
        e.set_max_operations(200_000);
        e.set_max_expr_depths(64, 32);
        e.set_max_string_size(1 << 20);
        e.set_max_array_size(100_000);
        e.set_max_map_size(10_000);
        if let Some(p) = prints {
            e.on_print(move |s| {
                if let Ok(mut v) = p.lock() {
                    v.push(s.to_string());
                }
            });
        }
        e
    }

    fn to_dynamic(v: &Value) -> Dynamic {
        match v {
            Value::Null => Dynamic::UNIT,
            Value::Bool(b) => Dynamic::from_bool(*b),
            Value::Int(i) => Dynamic::from_int(*i),
            Value::Float(f) => Dynamic::from_float(*f),
            Value::Str(s) => Dynamic::from(s.clone()),
            Value::List(l) => Dynamic::from_array(l.iter().map(to_dynamic).collect()),
        }
    }

    fn from_dynamic(d: Dynamic) -> Option<Value> {
        if d.is_unit() {
            return Some(Value::Null);
        }
        if let Ok(b) = d.as_bool() {
            return Some(Value::Bool(b));
        }
        if let Ok(i) = d.as_int() {
            return Some(Value::Int(i));
        }
        if let Ok(f) = d.as_float() {
            return Some(Value::Float(f));
        }
        if d.is_array() {
            let arr = d.into_array().ok()?;
            return Some(Value::List(arr.into_iter().filter_map(from_dynamic).collect()));
        }
        if d.is_string() || d.is_char() {
            return Some(Value::Str(d.to_string()));
        }
        None
    }

    fn rhai_scope(s: &Scope) -> rhai::Scope<'static> {
        let mut scope = rhai::Scope::new();
        let env: Map = s.env.iter().map(|(k, v)| (k.as_str().into(), Dynamic::from(v.clone()))).collect();
        let row: Map = s.row.iter().flatten().map(|(k, v)| (k.as_str().into(), Dynamic::from(v.clone()))).collect();
        scope.push_constant("env", env);
        scope.push_constant("row", row);
        scope.push_constant("platform", s.platform.clone());
        for (k, v) in &s.vars {
            scope.push_dynamic(k.as_str(), to_dynamic(v));
        }
        scope
    }

    pub fn check(expr: &str) -> Result<(), String> {
        engine(None).compile_expression(expr).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn eval(s: &Scope, expr: &str) -> Result<Value, EvalError> {
        let err = |message: String| EvalError::Expr { expr: expr.to_string(), message };
        let mut scope = rhai_scope(s);
        let d: Dynamic = engine(None).eval_expression_with_scope(&mut scope, expr).map_err(|e| err(e.to_string()))?;
        from_dynamic(d).ok_or_else(|| err("the result is not a string, number, boolean or list".into()))
    }

    pub fn run(s: &mut Scope, src: &str) -> Result<Vec<String>, EvalError> {
        let prints = Arc::new(Mutex::new(Vec::new()));
        let mut scope = rhai_scope(s);
        engine(Some(Arc::clone(&prints)))
            .run_with_scope(&mut scope, src)
            .map_err(|e| EvalError::Expr { expr: "script".into(), message: e.to_string() })?;
        for (name, is_const, value) in scope.iter() {
            if is_const {
                continue;
            }
            if let Some(v) = from_dynamic(value) {
                s.vars.insert(name.to_string(), v);
            }
        }
        let out = prints.lock().map(|v| v.clone()).unwrap_or_default();
        Ok(out)
    }
}

#[cfg(not(feature = "script"))]
mod script {
    use super::{EvalError, Scope, Value};

    pub fn check(expr: &str) -> Result<(), String> {
        Err(EvalError::ScriptDisabled(expr.to_string()).to_string())
    }

    pub fn eval(_s: &Scope, expr: &str) -> Result<Value, EvalError> {
        Err(EvalError::ScriptDisabled(expr.to_string()))
    }

    pub fn run(_s: &mut Scope, src: &str) -> Result<Vec<String>, EvalError> {
        Err(EvalError::ScriptDisabled(src.chars().take(40).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope() -> Scope {
        let mut s = Scope { platform: "android".into(), ..Default::default() };
        s.env.insert("USER".into(), "demo".into());
        s.row = Some([("email".to_string(), "a@b.c".to_string())].into_iter().collect());
        s.vars.insert("count".into(), Value::Int(2));
        s
    }

    #[test]
    fn plain_lookups_and_namespaces() {
        let s = scope();
        assert_eq!(s.eval("USER").unwrap(), Value::Str("demo".into()));
        assert_eq!(s.eval("env.USER").unwrap(), Value::Str("demo".into()));
        assert_eq!(s.eval("row.email").unwrap(), Value::Str("a@b.c".into()));
        assert_eq!(s.eval("email").unwrap(), Value::Str("a@b.c".into()));
        let e = s.eval("nope").unwrap_err();
        assert!(e.to_string().contains("row.email"), "{e}");
    }

    #[test]
    fn render_templates() {
        let s = scope();
        let t = Template::parse("hi ${USER} <${row.email}>").unwrap();
        assert_eq!(s.render(&t).unwrap(), "hi demo <a@b.c>");
    }

    #[cfg(feature = "script")]
    #[test]
    fn expressions_and_scripts() {
        let mut s = scope();
        assert_eq!(s.eval("count + 1").unwrap(), Value::Int(3));
        assert!(s.eval_bool("platform == \"android\" && count > 1").unwrap());
        assert_eq!(s.eval("env.USER + \"!\"").unwrap(), Value::Str("demo!".into()));
        let printed = s.run_script("let total = count * 10; print(\"t=\" + total); count = 5;").unwrap();
        assert_eq!(printed, vec!["t=20"]);
        assert_eq!(s.vars.get("total"), Some(&Value::Int(20)));
        assert_eq!(s.vars.get("count"), Some(&Value::Int(5)));
    }

    #[cfg(feature = "script")]
    #[test]
    fn sandbox_limits_runaway_loops() {
        let mut s = scope();
        let e = s.run_script("loop { }").unwrap_err();
        assert!(e.to_string().contains("script"), "{e}");
        assert!(check_syntax("1 +").is_err());
        assert!(check_syntax("a.b").is_ok());
    }

    #[test]
    fn truthiness() {
        assert!(!Value::Str("false".into()).truthy());
        assert!(!Value::Int(0).truthy());
        assert!(Value::Str("x".into()).truthy());
    }
}
