//! investigation boards (app/main.py)
use super::*;

// ── investigation boards (app/main.py) ───────────────────────────────────────

/// A FastAPI `Form(default)` parameter: an empty value counts as missing (None = required and missing: FastAPI's 422)
pub(super) fn form_param<'a>(f: &'a Form, name: &str, default: Option<&'a str>) -> Option<&'a str> {
    match f.get(name) {
        Some(v) if !v.is_empty() => Some(v),
        _ => default,
    }
}

pub(super) fn board_create(c: &mut Ctx, _: &[i64]) -> Option<Response<Body>> {
    let f = c.form()?;
    let wid = c.world_id()?;
    if !c.can_edit_section("boards")? {
        return None;
    }
    let name = form_param(&f, "name", None)?.to_string();
    let mut slug = String::new();
    let mut dash = false;
    for ch in crate::textfold::ascii_fold(&name).chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
            dash = false;
        } else if !dash {
            slug.push('-');
            dash = true;
        }
    }
    let base = slug.trim_matches('-').to_string();
    let base = if base.is_empty() { "board".to_string() } else { base };
    let taken = |sl: &str| -> Option<bool> { c.db.query_row("SELECT count(*) FROM invest_boards WHERE slug = ?1", [sl], |r| r.get::<_, i64>(0)).ok().map(|n| n > 0) };
    let mut slug = base.clone();
    let mut i = 2;
    while taken(&slug)? {
        slug = format!("{base}-{i}");
        i += 1;
    }
    orm::insert(
        &c.db,
        "invest_boards",
        &[
            ("world_id", Sql::Integer(wid)),
            ("name", s(&name)),
            ("slug", s(&slug)),
            ("description", s(form_param(&f, "description", Some(""))?)),
            ("canvas_bg", s(form_param(&f, "canvas_bg", Some("cork"))?)),
        ],
    )?;
    redirect(&format!("/boards/{slug}"))
}

/// The board by slug with the viewer's edit rights over it: Ok(board), or Err(answer) for Python's 404 / 403 (None: Python decides).
/// A GM edits any world's board; anyone else only the active world's, where the section must be open to them at the edit tier.
pub(super) fn editable_board(c: &Ctx, slug: &str) -> Option<Result<Map<String, Value>, Response<Body>>> {
    let Ok(b) = c.db.query_row("SELECT * FROM invest_boards WHERE slug = ?1 ORDER BY id LIMIT 1", [slug], |r| crate::layout::row_map(r)) else {
        return Some(Err(crate::idpages::refusal(404)));
    };
    if c.p.is_gm {
        return Some(Ok(b));
    }
    if b.get("world_id")?.as_i64() != c.world_id() {
        return None;
    }
    if !c.can_edit_section("boards")? {
        return Some(Err(crate::idpages::refusal(403)));
    }
    Some(Ok(b))
}

pub(super) fn board_save(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = match editable_board(c, slug)? {
        Ok(b) => b,
        Err(r) => return Some(r),
    };
    let body = c.json()?;
    let pick = |k: &str| body.get(k).cloned().unwrap_or(json!([]));
    let mut nodes = Map::new();
    nodes.insert("nodes".into(), pick("nodes"));
    nodes.insert("groups".into(), pick("groups"));
    orm::update(
        &c.db,
        "invest_boards",
        b.get("id")?.as_i64()?,
        &[("nodes_json", s(&nd_render::py_dumps(&Value::Object(nodes)))), ("edges_json", s(&nd_render::py_dumps(&pick("edges"))))],
    )?;
    json_response(&json!({"ok": true}))
}

pub(super) fn board_delete(c: &mut Ctx, slug: &str) -> Option<Response<Body>> {
    let b = match editable_board(c, slug)? {
        Ok(b) => b,
        Err(r) => return Some(r),
    };
    c.db.execute("DELETE FROM main.invest_boards WHERE id = ?1", [b.get("id")?.as_i64()?]).ok()?;
    redirect("/boards")
}
