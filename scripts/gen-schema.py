# Regenerates schema/flow.v1.json. Dev-only helper (never needed to run Orbit):
#   python3 scripts/gen-schema.py schema/flow.v1.json
# `cargo test -p orbit-flow --test schema` checks the result matches the parser.
import json, sys
R = lambda n: {"$ref": f"#/$defs/{n}"}
dur = {"description": "Duration: 500ms, 10s, 1.5s, 5m, or a number of milliseconds", "oneOf": [{"type": "string", "pattern": r"^\s*\d+(\.\d+)?\s*(ms|s|sec|m|min|h)?\s*$"}, {"type": "integer", "minimum": 0}]}
tmpl = {"type": ["string", "number", "boolean"], "description": "Text; ${name} inserts a variable, ${expr} an expression"}
text_spec = {"oneOf": [tmpl, {"type": "object", "additionalProperties": False, "minProperties": 1, "maxProperties": 1,
  "properties": {"regex": {"type": "string"}, "contains": {"type": "string"}, "equals": {"type": "string"}}}]}
sel_props = {k: R("textSpec") for k in ["id", "text", "desc", "class", "label"]}
sel_props.update({"index": {"type": "integer", "minimum": 0}})
sel_props.update({k: {"type": "boolean"} for k in ["enabled", "checked", "focused", "selected", "clickable"]})
sel_props.update({k: R("selector") for k in ["below", "above", "left_of", "right_of", "inside", "contains"]})
sel_props["point"] = {"type": "string", "description": "Last resort: \"50%, 82%\""}
def selector_with(extra):
    p = dict(sel_props); p.update(extra)
    return {"oneOf": [{"type": "string", "description": "Exact text or content description"}, {"type": "object", "additionalProperties": False, "minProperties": 1, "properties": p}]}
var_map = {"type": "object", "additionalProperties": tmpl, "propertyNames": {"pattern": "^[A-Za-z_][A-Za-z0-9_]*$"}}
direction = {"enum": ["up", "down", "left", "right"]}
cond = {"oneOf": [{"type": "string"}, {"type": "object", "additionalProperties": False, "minProperties": 1, "properties": {
  "visible": R("selector"), "not_visible": R("selector"), "platform": {"enum": ["android", "ios"]}, "env": var_map,
  "expr": {"type": "string"}, "all": {"type": "array", "items": R("condition")}, "any": {"type": "array", "items": R("condition")}, "not": R("condition")}}]}
nullable_str = {"type": ["string", "null"]}
actions = {
 "launch": {"oneOf": [{"type": ["string", "null"]}, {"type": "object", "additionalProperties": False, "properties": {"app": {"type": "string"}, "clear": {"type": "boolean"}, "stop": {"type": "boolean"}, "permissions": {"enum": ["grant", "deny", "keep"]}, "args": var_map}}]},
 "stop": nullable_str, "clear_data": nullable_str,
 "tap": R("selector"), "double_tap": R("selector"),
 "long_press": selector_with({"hold": R("duration")}),
 "type": {"oneOf": [tmpl, {"type": "object", "additionalProperties": False, "required": ["text"], "properties": {"text": tmpl, "into": R("selector"), "clear": {"type": "boolean"}}}]},
 "erase": {"type": ["integer", "null"], "minimum": 0},
 "key": {"enum": ["back","home","enter","tab","delete","space","escape","menu","app_switch","search","up","down","left","right","volume_up","volume_down","power"]},
 "back": {"type": "null"}, "home": {"type": "null"}, "hide_keyboard": {"type": "null"},
 "swipe": {"oneOf": [direction, {"type": "object", "additionalProperties": False, "properties": {"direction": direction, "from": R("selector"), "to": R("selector"), "on": R("selector"), "duration": R("duration")}}]},
 "scroll_until": {"oneOf": [{"type": "string"}, {"type": "object", "additionalProperties": False, "required": ["visible"], "properties": {"visible": R("selector"), "direction": direction, "max": {"type": "integer", "minimum": 1}}}]},
 "wait": {"oneOf": [R("duration"), {"const": "settle"}, {"type": "object", "additionalProperties": False, "minProperties": 1, "properties": {"visible": R("selector"), "gone": R("selector"), "settle": {"type": ["boolean", "null"]}, "timeout": R("duration")}}]},
 "assert": {"oneOf": [{"type": "string"}, {"type": "object", "additionalProperties": False, "properties": {
    "visible": R("selector"), "not_visible": R("selector"), "enabled": R("selector"), "disabled": R("selector"), "checked": R("selector"), "unchecked": R("selector"),
    "text": selector_with({"equals": tmpl, "matches": {"type": "string"}}), "expr": {"type": "string"}, "message": tmpl, "timeout": R("duration")}}]},
 "if": R("condition"),
 "repeat": {"type": "object", "additionalProperties": False, "required": ["steps"], "properties": {"times": tmpl, "while": R("condition"), "until": R("condition"), "max": {"type": "integer", "minimum": 1}, "steps": R("steps")}},
 "for_each": {"type": "object", "additionalProperties": False, "required": ["in", "steps"], "properties": {"in": {"oneOf": [{"type": "array", "items": tmpl}, {"type": "string"}]}, "as": {"type": "string"}, "steps": R("steps")}},
 "run": {"oneOf": [{"type": "string"}, {"type": "object", "additionalProperties": False, "required": ["file"], "properties": {"file": {"type": "string"}, "env": var_map}}]},
 "set": var_map, "script": {"type": "string"}, "screenshot": nullable_str, "fail": tmpl, "log": tmpl,
}
options = {"timeout": R("duration"), "retries": {"type": "integer", "minimum": 0}, "optional": {"type": "boolean"}, "when": R("condition"), "label": {"type": "string"}, "then": R("steps"), "else": R("steps")}
step_obj = {"type": "object", "additionalProperties": False, "properties": {**actions, **options}, "oneOf": [{"required": [k]} for k in actions]}
bare = ["launch", "stop", "clear_data", "back", "home", "hide_keyboard", "screenshot"]
schema = {
 "$schema": "https://json-schema.org/draft/2020-12/schema",
 "$id": "https://orbit.invalid/schema/flow.v1.json",
 "title": "Orbit flow (format version 1)",
 "description": "A mobile test flow for Orbit. Reference: docs/FLOW_FORMAT.md",
 "type": "object", "additionalProperties": False, "required": ["steps"],
 "properties": {
  "version": {"const": 1}, "name": {"type": "string"},
  "app": {"oneOf": [{"type": "string"}, {"type": "object", "additionalProperties": False, "properties": {"android": {"type": "string"}, "ios": {"type": "string"}}}]},
  "platform": {"enum": ["android", "ios", "any"]}, "tags": {"type": "array", "items": {"type": "string"}},
  "env": var_map,
  "data": {"oneOf": [{"type": "string", "description": "CSV file, relative to this flow"}, {"type": "array", "items": {"type": "object"}}]},
  "needs": {"type": "array", "items": {"type": "string"}, "description": "Resource locks: flows sharing a name never run at the same time"},
  "timeout": R("duration"),
  "defaults": {"type": "object", "additionalProperties": False, "properties": {"timeout": R("duration"), "retries": {"type": "integer", "minimum": 0}}},
  "setup": R("steps"), "steps": R("steps"), "teardown": R("steps")},
 "$defs": {"duration": dur, "textSpec": text_spec, "selector": selector_with({}), "condition": cond,
   "steps": {"type": ["array", "null"], "items": R("step")},
   "step": {"oneOf": [{"enum": bare}, step_obj]}},
}
json.dump(schema, open(sys.argv[1], "w"), indent=2); open(sys.argv[1], "a").write("\n")
