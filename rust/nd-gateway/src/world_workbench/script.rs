//! The Workbench's calculator and scripting tool: `run_script` (a Rhai script in a sandbox) and `roll_dice`.
//!
//! Rhai is pure Rust and has no way out by itself: no file, network, process or clock access exists in the engine built here (`no_module` removes `import`, `no_time`
//! removes timestamps and `sleep`, `eval` is disabled). On top of that every run has hard limits: operations, call depth, expression depth, string / array / map
//! size, output size and wall time. The script runs on its own thread with a roomy stack, so a runaway or panicking script can only lose its own run.
//! A script reads the project's data only through what the caller hands it: `DATA` (any JSON) and `EVIDENCE` (an array of passage strings).
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use rhai::{Array, Dynamic, Engine, ImmutableString, Map, Scope};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

pub const MAX_OPERATIONS: u64 = 3_000_000;
pub const MAX_CALL_LEVELS: usize = 24;
pub const MAX_STRING: usize = 200_000;
pub const MAX_ARRAY: usize = 20_000;
pub const MAX_MAP: usize = 4_000;
pub const MAX_OUTPUT: usize = 24_000;
pub const MAX_CODE: usize = 40_000;
pub const WALL: Duration = Duration::from_secs(4);

// ── dice ────────────────────────────────────────────────────────────────────────────────────────────────────────────

/// One term of a dice expression: `NdM` with an optional keep/drop (`kh2`, `kl1`, `dh1`, `dl1`), or a flat number.
#[derive(Debug, Clone, PartialEq)]
pub enum Term {
    Dice { n: u32, sides: u32, keep: Option<(bool, bool, u32)>, neg: bool }, // keep: (keep?, highest?, count)
    Flat(i64),
}

pub fn parse_dice(text: &str) -> Result<Vec<Term>, String> {
    let s: String = text.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    if s.is_empty() {
        return Err("Say what to roll, like 2d6+3".into());
    }
    if s.len() > 120 {
        return Err("That dice expression is too long".into());
    }
    let b = s.as_bytes();
    let (mut i, mut terms, mut dice_total) = (0usize, Vec::new(), 0u32);
    let mut neg = false;
    let mut first = true;
    while i < b.len() {
        if b[i] == b'+' || b[i] == b'-' {
            neg = b[i] == b'-';
            i += 1;
        } else if !first {
            return Err(format!("Unexpected \"{}\" in the dice expression", &s[i..(i + 1).min(s.len())]));
        }
        first = false;
        let num = |i: &mut usize| -> Option<u32> {
            let st = *i;
            while *i < b.len() && b[*i].is_ascii_digit() {
                *i += 1;
            }
            if st == *i || *i - st > 6 { None } else { s[st..*i].parse().ok() }
        };
        let lead = num(&mut i);
        if i < b.len() && b[i] == b'd' {
            i += 1;
            let sides = if i < b.len() && b[i] == b'%' { i += 1; 100 } else { num(&mut i).ok_or("A die needs its sides, like d20")? };
            let n = lead.unwrap_or(1);
            if n == 0 || n > 200 || sides == 0 || sides > 100_000 {
                return Err("Use 1 to 200 dice with 1 to 100000 sides".into());
            }
            dice_total += n;
            let mut keep = None;
            if i + 1 < b.len() && (b[i] == b'k' || b[i] == b'd') && (b[i + 1] == b'h' || b[i + 1] == b'l') {
                let (k, high) = (b[i] == b'k', b[i + 1] == b'h');
                i += 2;
                let c = num(&mut i).unwrap_or(1);
                keep = Some((k, high, c.min(n)));
            }
            terms.push(Term::Dice { n, sides, keep, neg });
        } else {
            let v = lead.ok_or_else(|| format!("Cannot read the dice expression near \"{}\"", &s[i.min(s.len())..]))?;
            terms.push(Term::Flat(if neg { -(v as i64) } else { v as i64 }));
        }
        neg = false;
    }
    if dice_total > 500 {
        return Err("At most 500 dice in one roll".into());
    }
    Ok(terms)
}

/// Roll the terms once: (total, the dice as `[[kept..], [dropped..]]` per term, text)
pub fn roll_terms(terms: &[Term], rng: &mut StdRng) -> (i64, Vec<Value>) {
    let mut total = 0i64;
    let mut detail = Vec::new();
    for t in terms {
        match t {
            Term::Flat(v) => {
                total += v;
                detail.push(json!({"flat": v}));
            }
            Term::Dice { n, sides, keep, neg } => {
                let mut rolls: Vec<i64> = (0..*n).map(|_| rng.gen_range(1..=*sides as i64)).collect();
                let all = rolls.clone();
                if let Some((k, high, c)) = keep {
                    let mut idx: Vec<usize> = (0..rolls.len()).collect();
                    idx.sort_by_key(|&i| rolls[i]);
                    let c = *c as usize;
                    // indexes to keep
                    let kept: Vec<usize> = match (k, high) {
                        (true, true) => idx[idx.len() - c..].to_vec(),
                        (true, false) => idx[..c].to_vec(),
                        (false, true) => idx[..idx.len() - c].to_vec(),
                        (false, false) => idx[c..].to_vec(),
                    };
                    rolls = all.iter().enumerate().filter(|(i, _)| kept.contains(i)).map(|(_, v)| *v).collect();
                }
                let sum: i64 = rolls.iter().sum();
                total += if *neg { -sum } else { sum };
                detail.push(json!({"dice": all, "kept": rolls, "sides": sides, "negative": neg}));
            }
        }
    }
    (total, detail)
}

/// The exact distribution of the terms (all dice summed; keep/drop terms are simulated, not enumerated): (min, max, mean, P(total >= x) for x in range) when the
/// expression has no keep/drop, else a 40 000-roll simulation.
pub fn distribution(terms: &[Term]) -> (i64, i64, f64, Vec<(i64, f64)>, bool) {
    let has_keep = terms.iter().any(|t| matches!(t, Term::Dice { keep: Some(_), .. }));
    let mut pmf: std::collections::BTreeMap<i64, f64> = std::collections::BTreeMap::new();
    if !has_keep {
        pmf.insert(0, 1.0);
        for t in terms {
            match t {
                Term::Flat(v) => pmf = pmf.into_iter().map(|(k, p)| (k + v, p)).collect(),
                Term::Dice { n, sides, neg, .. } => {
                    for _ in 0..*n {
                        let mut next = std::collections::BTreeMap::new();
                        for (k, p) in &pmf {
                            for f in 1..=*sides as i64 {
                                let d = if *neg { -f } else { f };
                                *next.entry(k + d).or_insert(0.0) += p / *sides as f64;
                            }
                        }
                        pmf = next;
                        if pmf.len() > 200_000 {
                            break;
                        }
                    }
                }
            }
        }
    } else {
        let mut rng = StdRng::seed_from_u64(0x4e44);
        let runs = 40_000;
        for _ in 0..runs {
            *pmf.entry(roll_terms(terms, &mut rng).0).or_insert(0.0) += 1.0 / runs as f64;
        }
    }
    let (min, max) = (*pmf.keys().next().unwrap_or(&0), *pmf.keys().next_back().unwrap_or(&0));
    let mean: f64 = pmf.iter().map(|(k, p)| *k as f64 * p).sum();
    let mut at_least = Vec::new();
    let mut acc = 0.0;
    for (k, p) in pmf.iter().rev() {
        acc += p;
        at_least.push((*k, acc.min(1.0)));
    }
    at_least.reverse();
    (min, max, mean, at_least, has_keep)
}

/// `roll_dice`: `notation`, `times` (1-100), optional `seed` (a number: the same seed gives the same rolls) and optional `target` (the chance the total is at least it).
pub fn roll_dice(input: &Value) -> Value {
    let notation = input.get("notation").or_else(|| input.get("dice")).or_else(|| input.get("expression")).and_then(Value::as_str).unwrap_or("");
    let terms = match parse_dice(notation) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "detail": e}),
    };
    let times = input.get("times").and_then(Value::as_i64).unwrap_or(1).clamp(1, 100) as usize;
    let seed = input.get("seed").and_then(Value::as_u64);
    let mut rng = match seed {
        Some(s) => StdRng::seed_from_u64(s),
        None => StdRng::from_entropy(),
    };
    let rolls: Vec<Value> = (0..times)
        .map(|_| {
            let (total, detail) = roll_terms(&terms, &mut rng);
            json!({"total": total, "dice": detail})
        })
        .collect();
    let (min, max, mean, at_least, simulated) = distribution(&terms);
    let mut out = json!({"ok": true, "notation": notation.trim(), "rolls": rolls, "totals": rolls.iter().map(|r| r["total"].clone()).collect::<Vec<_>>(),
        "min": min, "max": max, "mean": (mean * 1000.0).round() / 1000.0, "seeded": seed.is_some(), "odds_are_simulated": simulated});
    if let Some(t) = input.get("target").and_then(Value::as_i64) {
        let p = if t <= min { 1.0 } else { at_least.iter().find(|(k, _)| *k >= t).map(|(_, p)| *p).unwrap_or(0.0) };
        out["target"] = json!(t);
        out["chance_at_least_target"] = json!((p * 10000.0).round() / 10000.0);
    }
    out
}

// ── the script engine ───────────────────────────────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Run {
    pub ok: bool,
    pub output: String,
    pub value: Value,
    pub error: String,
    pub ops: u64,
    pub ms: u128,
    pub truncated: bool,
}

impl Run {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"ok": self.ok, "output": self.output, "value": self.value, "ops": self.ops, "ms": self.ms, "truncated": self.truncated});
        if !self.ok {
            v["error"] = json!(self.error);
            v["detail"] = json!(self.error);
        }
        v
    }
}

fn dyn_to_json(d: &Dynamic) -> Value {
    rhai::serde::from_dynamic::<Value>(d).unwrap_or_else(|_| Value::String(d.to_string()))
}

fn csv_cell(v: &Dynamic) -> String {
    let s = v.to_string();
    if s.contains([',', '"', '\n']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}

fn build_engine(out: Rc<RefCell<String>>, over: Rc<RefCell<bool>>, rng: Rc<RefCell<StdRng>>, started: Instant) -> Engine {
    let mut e = Engine::new();
    e.set_max_operations(MAX_OPERATIONS);
    e.set_max_call_levels(MAX_CALL_LEVELS);
    e.set_max_expr_depths(48, 24);
    e.set_max_string_size(MAX_STRING);
    e.set_max_array_size(MAX_ARRAY);
    e.set_max_map_size(MAX_MAP);
    e.disable_symbol("eval");
    // the standard package has a blocking `sleep`: replace both forms with a refusal
    e.register_fn("sleep", |_: f64| -> Result<(), Box<rhai::EvalAltResult>> { Err("sleep is not available".into()) });
    e.register_fn("sleep", |_: i64| -> Result<(), Box<rhai::EvalAltResult>> { Err("sleep is not available".into()) });
    e.on_progress(move |_| if started.elapsed() > WALL { Some(Dynamic::from("wall-time")) } else { None });
    let (o1, ov1) = (out.clone(), over.clone());
    e.on_print(move |s| push_line(&o1, &ov1, s));
    let (o2, ov2) = (out, over);
    e.on_debug(move |s, _, _| push_line(&o2, &ov2, s));

    let r = rng.clone();
    e.register_fn("d", move |sides: i64| -> i64 { if sides < 1 { 0 } else { r.borrow_mut().gen_range(1..=sides) } });
    let r = rng.clone();
    e.register_fn("rand_int", move |a: i64, b: i64| -> i64 { let (lo, hi) = (a.min(b), a.max(b)); r.borrow_mut().gen_range(lo..=hi) });
    let r = rng.clone();
    e.register_fn("rand_float", move || -> f64 { r.borrow_mut().gen::<f64>() });
    let r = rng.clone();
    e.register_fn("chance", move |p: f64| -> bool { r.borrow_mut().gen::<f64>() < p });
    let r = rng.clone();
    e.register_fn("roll", move |notation: ImmutableString| -> Result<Map, Box<rhai::EvalAltResult>> {
        let terms = parse_dice(&notation).map_err(|m| -> Box<rhai::EvalAltResult> { m.into() })?;
        let (total, detail) = roll_terms(&terms, &mut r.borrow_mut());
        let mut m = Map::new();
        m.insert("total".into(), Dynamic::from(total));
        m.insert("detail".into(), rhai::serde::to_dynamic(&detail).unwrap_or(Dynamic::UNIT));
        Ok(m)
    });
    let r = rng.clone();
    e.register_fn("choose", move |a: Array| -> Dynamic { if a.is_empty() { Dynamic::UNIT } else { let i = r.borrow_mut().gen_range(0..a.len()); a[i].clone() } });
    let r = rng.clone();
    e.register_fn("shuffle", move |mut a: Array| -> Array {
        for i in (1..a.len()).rev() {
            let j = r.borrow_mut().gen_range(0..=i);
            a.swap(i, j);
        }
        a
    });
    let r = rng;
    e.register_fn("weighted_choice", move |items: Array, weights: Array| -> Dynamic {
        let w: Vec<f64> = weights.iter().map(|x| x.as_float().or_else(|_| x.as_int().map(|i| i as f64)).unwrap_or(0.0).max(0.0)).collect();
        let sum: f64 = w.iter().take(items.len()).sum();
        if items.is_empty() || sum <= 0.0 {
            return Dynamic::UNIT;
        }
        let mut pick = r.borrow_mut().gen::<f64>() * sum;
        for (i, x) in items.iter().enumerate() {
            pick -= w.get(i).copied().unwrap_or(0.0);
            if pick < 0.0 {
                return x.clone();
            }
        }
        items[items.len() - 1].clone()
    });
    e.register_fn("to_json", |v: Dynamic| -> String { serde_json::to_string_pretty(&dyn_to_json(&v)).unwrap_or_default() });
    e.register_fn("parse_json", |s: ImmutableString| -> Result<Dynamic, Box<rhai::EvalAltResult>> {
        let v: Value = serde_json::from_str(&s).map_err(|er| -> Box<rhai::EvalAltResult> { format!("Not valid JSON: {er}").into() })?;
        rhai::serde::to_dynamic(&v)
    });
    // a Markdown table from an array of rows (the first row is the header)
    e.register_fn("md_table", |rows: Array| -> String {
        let mut out = String::new();
        for (i, row) in rows.iter().enumerate() {
            let cells: Vec<String> = row.clone().try_cast::<Array>().unwrap_or_default().iter().map(|c| c.to_string().replace('|', "\\|").replace('\n', " ")).collect();
            out.push_str(&format!("| {} |\n", cells.join(" | ")));
            if i == 0 {
                out.push_str(&format!("|{}\n", " --- |".repeat(cells.len().max(1))));
            }
        }
        out
    });
    e.register_fn("csv_text", |rows: Array| -> String {
        rows.iter().map(|row| row.clone().try_cast::<Array>().unwrap_or_default().iter().map(csv_cell).collect::<Vec<_>>().join(",")).collect::<Vec<_>>().join("\n")
    });
    e.register_fn("csv_rows", |text: ImmutableString| -> Array {
        text.lines().take(MAX_ARRAY).map(|l| Dynamic::from(l.split(',').map(|c| Dynamic::from(c.trim().trim_matches('"').to_string())).collect::<Array>())).collect()
    });
    e.register_fn("round_to", |x: f64, places: i64| -> f64 { let f = 10f64.powi(places.clamp(0, 12) as i32); (x * f).round() / f });
    e.register_fn("binomial", |n: i64, k: i64| -> f64 {
        if k < 0 || k > n || n > 1000 { return 0.0; }
        let k = k.min(n - k);
        (0..k).fold(1.0f64, |acc, i| acc * (n - i) as f64 / (i + 1) as f64)
    });
    e
}

fn push_line(out: &Rc<RefCell<String>>, over: &Rc<RefCell<bool>>, s: &str) {
    let mut o = out.borrow_mut();
    if o.len() >= MAX_OUTPUT {
        *over.borrow_mut() = true;
        return;
    }
    o.push_str(s);
    o.push('\n');
    if o.len() > MAX_OUTPUT {
        let mut cut = MAX_OUTPUT;
        while !o.is_char_boundary(cut) {
            cut -= 1;
        }
        o.truncate(cut);
        *over.borrow_mut() = true;
    }
}

/// Run `code` with the given `DATA` and `EVIDENCE`. Never panics; a script that runs too long, too deep or too big ends with an error that says which limit it hit.
pub fn run(code: &str, data: &Value, evidence: &[String], seed: Option<u64>) -> Run {
    if code.trim().is_empty() {
        return Run { ok: false, output: String::new(), value: Value::Null, error: "Send the script in \"code\"".into(), ops: 0, ms: 0, truncated: false };
    }
    if code.len() > MAX_CODE {
        return Run { ok: false, output: String::new(), value: Value::Null, error: format!("The script is longer than {MAX_CODE} characters"), ops: 0, ms: 0, truncated: false };
    }
    let (code, data, evidence) = (code.to_string(), data.clone(), evidence.to_vec());
    let handle = std::thread::Builder::new().name("nd-script".into()).stack_size(24 * 1024 * 1024).spawn(move || run_here(&code, &data, &evidence, seed));
    match handle.map(|h| h.join()) {
        Ok(Ok(r)) => r,
        _ => Run { ok: false, output: String::new(), value: Value::Null, error: "The script engine stopped unexpectedly".into(), ops: 0, ms: 0, truncated: false },
    }
}

fn run_here(code: &str, data: &Value, evidence: &[String], seed: Option<u64>) -> Run {
    let started = Instant::now();
    let out = Rc::new(RefCell::new(String::new()));
    let over = Rc::new(RefCell::new(false));
    let rng = Rc::new(RefCell::new(match seed {
        Some(s) => StdRng::seed_from_u64(s),
        None => StdRng::from_entropy(),
    }));
    let ops = Rc::new(RefCell::new(0u64));
    let engine = build_engine(out.clone(), over.clone(), rng, started);
    let mut scope = Scope::new();
    scope.push_constant("DATA", rhai::serde::to_dynamic(data).unwrap_or(Dynamic::UNIT));
    scope.push_constant("EVIDENCE", evidence.iter().map(|s| Dynamic::from(s.clone())).collect::<Array>());
    let result = engine.eval_with_scope::<Dynamic>(&mut scope, code);
    let _ = ops;
    let ms = started.elapsed().as_millis();
    let output = out.borrow().clone();
    let truncated = *over.borrow();
    match result {
        Ok(v) => Run { ok: true, output, value: if v.is_unit() { Value::Null } else { dyn_to_json(&v) }, error: String::new(), ops: 0, ms, truncated },
        Err(e) => {
            use rhai::EvalAltResult as E;
            let msg = match *e {
                E::ErrorTerminated(..) => format!("Stopped: the script ran longer than {} seconds", WALL.as_secs()),
                E::ErrorTooManyOperations(..) => format!("Stopped: more than {MAX_OPERATIONS} operations"),
                E::ErrorStackOverflow(..) => "Stopped: calls nested too deeply".to_string(),
                E::ErrorDataTooLarge(what, _) => format!("Stopped: {what} grew past the limit"),
                other => other.to_string(),
            };
            Run { ok: false, output, value: Value::Null, error: msg, ops: 0, ms, truncated }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maths_and_the_final_value() {
        let r = run("let a = 2 + 3 * 4; print(`a=${a}`); a * 2", &Value::Null, &[], None);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.output, "a=14\n");
        assert_eq!(r.value, json!(28));
    }

    #[test]
    fn data_and_evidence_come_in_as_constants() {
        let r = run("let t = 0; for x in DATA.hp { t += x; } print(EVIDENCE.len()); t", &json!({"hp": [3, 4, 5]}), &["a".into(), "b".into()], None);
        assert_eq!((r.ok, r.value.clone(), r.output.as_str()), (true, json!(12), "2\n"), "{r:?}");
    }

    #[test]
    fn no_way_out_of_the_sandbox() {
        for code in ["import \"x\" as m;", "eval(\"1\")", "sleep(1.0)", "timestamp()", "open(\"/etc/passwd\")", "read_file(\"/etc/passwd\")", "system(\"id\")"] {
            let r = run(code, &Value::Null, &[], None);
            assert!(!r.ok, "{code} must not run: {r:?}");
        }
    }

    #[test]
    fn an_endless_loop_hits_the_operation_limit() {
        let r = run("let i = 0; loop { i += 1; }", &Value::Null, &[], None);
        assert!(!r.ok && r.error.contains("operations"), "{r:?}");
    }

    #[test]
    fn deep_recursion_and_huge_data_are_stopped() {
        let r = run("fn f(n) { f(n + 1) } f(0)", &Value::Null, &[], None);
        assert!(!r.ok, "{r:?}");
        let r = run("let s = \"x\"; loop { s += s; }", &Value::Null, &[], None);
        assert!(!r.ok && r.error.contains("limit"), "{r:?}");
        let r = run("let a = []; loop { a.push(1); }", &Value::Null, &[], None);
        assert!(!r.ok, "{r:?}");
    }

    #[test]
    fn output_is_capped() {
        let r = run("for i in 0..5000 { print(\"line of text number \" + i); }", &Value::Null, &[], None);
        assert!(r.ok && r.truncated && r.output.len() <= MAX_OUTPUT, "{} {}", r.output.len(), r.truncated);
    }

    #[test]
    fn a_seed_repeats_the_rolls() {
        let a = run("[d(20), d(20), roll(\"4d6kh3\").total, choose([1,2,3,4,5])]", &Value::Null, &[], Some(7));
        let b = run("[d(20), d(20), roll(\"4d6kh3\").total, choose([1,2,3,4,5])]", &Value::Null, &[], Some(7));
        assert!(a.ok && a.value == b.value, "{a:?}");
    }

    #[test]
    fn json_and_tables() {
        let r = run("let v = parse_json(\"{\\\"a\\\":[1,2]}\"); print(to_json(v)); md_table([[\"n\",\"v\"],[\"x\",1]])", &Value::Null, &[], None);
        assert!(r.ok, "{r:?}");
        assert_eq!(r.value, json!("| n | v |\n| --- | --- |\n| x | 1 |\n"));
        assert!(r.output.contains("\"a\""));
    }

    #[test]
    fn a_script_error_is_reported_not_raised() {
        let r = run("let x = ;", &Value::Null, &[], None);
        assert!(!r.ok && !r.error.is_empty());
        let r = run("1 / 0", &Value::Null, &[], None);
        assert!(!r.ok);
    }

    #[test]
    fn dice_notation_and_exact_odds() {
        assert!(parse_dice("2d6+3").is_ok() && parse_dice("4d6kh3").is_ok() && parse_dice("d20-1").is_ok() && parse_dice("d%").is_ok());
        assert!(parse_dice("").is_err() && parse_dice("2d").is_err() && parse_dice("0d6").is_err() && parse_dice("999d6").is_err() && parse_dice("2d6*3").is_err());
        let r = roll_dice(&json!({"notation": "2d6", "seed": 3, "times": 5, "target": 7}));
        assert_eq!((r["min"].clone(), r["max"].clone(), r["mean"].clone()), (json!(2), json!(12), json!(7.0)));
        assert_eq!(r["chance_at_least_target"], json!(0.5833)); // 21/36
        assert_eq!(r["totals"].as_array().unwrap().len(), 5);
        assert_eq!(r, roll_dice(&json!({"notation": "2d6", "seed": 3, "times": 5, "target": 7})), "seeded rolls repeat");
        let k = roll_dice(&json!({"notation": "4d6kh3", "seed": 1}));
        assert_eq!(k["odds_are_simulated"], json!(true));
        let kept = k["rolls"][0]["dice"][0]["kept"].as_array().unwrap().len();
        assert_eq!(kept, 3);
        assert_eq!(roll_dice(&json!({"notation": "oops"}))["ok"], json!(false));
    }
}
