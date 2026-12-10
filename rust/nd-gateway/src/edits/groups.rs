//! player groups (app/groups.py)
use super::*;

// ── player groups (app/groups.py) ──

/// The ids in an entity's `group_ids_json` (plain ints; anything else is ignored, as `parse_ids` does)
pub(super) fn group_id_list(raw: Option<&str>) -> Vec<i64> {
    match raw.filter(|r| !r.is_empty()).and_then(|r| serde_json::from_str::<Value>(r).ok()) {
        Some(Value::Array(a)) => a.iter().filter_map(|v| v.as_i64()).collect(),
        _ => vec![],
    }
}

/// `valid_group_ids`: these ids that are groups of the world, once each, in id order
pub(super) fn valid_group_ids(db: &Connection, world: i64, ids: &[i64]) -> Vec<i64> {
    let mut out: Vec<i64> = vec![];
    for id in ids {
        let ok = db.query_row("SELECT 1 FROM player_groups WHERE id = ?1 AND world_id = ?2", [id, &world], |_| Ok(())).is_ok();
        if ok && !out.contains(id) {
            out.push(*id);
        }
    }
    out.sort();
    out
}

/// `apply_to_entity`: limit the entity to these groups (no valid group = GM only): hidden from everyone, visible to the groups' members
pub(super) fn apply_group_access(db: &Connection, entity_id: i64, world: i64, wanted: &[i64]) -> Option<()> {
    let gids = valid_group_ids(db, world, wanted);
    let json = if gids.is_empty() { String::new() } else { nd_render::py_dumps(&json!(gids)) };
    orm::update(db, "entities", entity_id, &[("group_ids_json", s(&json)), ("visible_to_players", Sql::Integer(0))])?;
    let mut members: Vec<i64> = vec![];
    for g in &gids {
        let mut st = db.prepare_cached("SELECT user_id FROM world_memberships WHERE world_id = ?1 AND group_id = ?2").ok()?;
        for u in st.query_map([world, *g], |r| r.get::<_, i64>(0)).ok()? {
            let u = u.ok()?;
            if !members.contains(&u) {
                members.push(u);
            }
        }
    }
    members.sort();
    sync_access(db, entity_id, &members)
}

/// `resync`: after a member changed group or a group went away, every group-limited entity of the world is brought back in step
pub(super) fn resync_groups(db: &Connection, world: i64) -> Option<()> {
    let mut st = db.prepare_cached("SELECT id, group_ids_json FROM entities WHERE world_id = ?1 AND group_ids_json IS NOT NULL AND group_ids_json != ''").ok()?;
    let found: Vec<(i64, String)> = st.query_map([world], |r| Ok((r.get(0)?, r.get(1)?))).ok()?.collect::<Result<Vec<_>, _>>().ok()?;
    for (id, raw) in found {
        apply_group_access(db, id, world, &group_id_list(Some(&raw)))?;
    }
    Some(())
}

pub(super) fn groups_gm_world(c: &Ctx) -> Option<i64> {
    if !c.p.is_gm {
        return None; // the 403 is Python's
    }
    c.world_id()
}

pub(super) fn groups_new(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let name = take_chars(&strip(opt(&f, "name", "")), 120);
    let have: i64 = c.db.query_row("SELECT count(*) FROM player_groups WHERE world_id = ?1", [wid], |r| r.get(0)).ok()?;
    if name.is_empty() || have >= 50 {
        return None; // the 400s are Python's
    }
    orm::insert(&c.db, "player_groups", &[("world_id", Sql::Integer(wid)), ("name", s(&name))])?;
    redirect("/groups")
}

pub(super) fn group_of_world(c: &Ctx, wid: i64, gid: i64) -> Option<()> {
    c.db.query_row("SELECT 1 FROM player_groups WHERE id = ?1 AND world_id = ?2", [gid, wid], |_| Ok(())).ok()
}

pub(super) fn groups_rename(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    group_of_world(c, wid, ids[0])?;
    let name = take_chars(&strip(opt(&f, "name", "")), 120);
    if name.is_empty() {
        return None;
    }
    orm::update(&c.db, "player_groups", ids[0], &[("name", s(&name))])?;
    redirect("/groups")
}

/// a "move to" choice: "shared" -> NULL, "hidden" (or blank) -> 0, a group id of this world -> that id (None = not a valid choice)
pub(super) fn group_target(c: &Ctx, wid: i64, raw: &str) -> Option<Sql> {
    let raw = raw.trim();
    if raw == "shared" {
        return Some(Sql::Null);
    }
    if !raw.is_empty() && raw.len() <= 15 && raw.bytes().all(|b| b.is_ascii_digit()) && raw.parse::<i64>().ok()? != 0 {
        let g: i64 = raw.parse().ok()?;
        group_of_world(c, wid, g)?;
        return Some(Sql::Integer(g));
    }
    Some(Sql::Integer(0))
}

/// groups.move_content: every row of the world whose group is `src` (NULL = shared) goes to `target`, in one table or all
pub(super) fn move_group_content(db: &Connection, wid: i64, src: &Sql, target: &Sql, table: &str) -> Option<()> {
    for t in crate::grp::SCOPED {
        if table != "all" && table != t {
            continue;
        }
        let (cond, mut p): (&str, Vec<Sql>) = match src {
            Sql::Null => ("group_id IS NULL", vec![]),
            v => ("group_id = ?", vec![v.clone()]),
        };
        let mut vals = vec![target.clone(), Sql::Integer(wid)];
        vals.append(&mut p);
        db.execute(&format!("UPDATE main.{t} SET group_id = ? WHERE world_id = ? AND {cond}"), rusqlite::params_from_iter(vals.iter())).ok()?;
    }
    Some(())
}

pub(super) fn groups_delete(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    group_of_world(c, wid, ids[0])?;
    let target = group_target(c, wid, opt(&f, "move_to", "hidden"))?;
    if matches!(target, Sql::Integer(t) if t == ids[0]) {
        return None; // the 400 is Python's
    }
    move_group_content(&c.db, wid, &Sql::Integer(ids[0]), &target, "all")?;
    c.db.execute("UPDATE world_memberships SET group_id = NULL WHERE world_id = ?1 AND group_id = ?2", [wid, ids[0]]).ok()?;
    c.db.execute("DELETE FROM player_groups WHERE id = ?1", [ids[0]]).ok()?;
    resync_groups(&c.db, wid)?;
    redirect("/groups")
}

pub(super) fn groups_move_content(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let table = opt(&f, "table", "all");
    if table != "all" && !crate::grp::is_scoped(table) {
        return None;
    }
    let source = opt(&f, "source", "");
    let src = match source {
        "shared" => Sql::Null,
        "hidden" => Sql::Integer(0),
        v if !v.is_empty() && v.len() <= 15 && v.bytes().all(|b| b.is_ascii_digit()) => {
            let g: i64 = v.parse().ok()?;
            if g != 0 {
                group_of_world(c, wid, g)?;
            }
            Sql::Integer(g)
        }
        _ => return None,
    };
    let traw = opt(&f, "target", "");
    if traw.trim().is_empty() {
        return None;
    }
    let target = group_target(c, wid, traw)?;
    if same_group(&src, &target) {
        return None;
    }
    move_group_content(&c.db, wid, &src, &target, table)?;
    redirect("/groups")
}

pub(super) fn same_group(a: &Sql, b: &Sql) -> bool {
    match (a, b) {
        (Sql::Null, Sql::Null) => true,
        (Sql::Integer(x), Sql::Integer(y)) => x == y,
        _ => false,
    }
}

/// the top bar's "Playing: <group>" chooser (a GM or GM-Assistant)
pub(super) fn groups_switch(c: &mut Ctx, _ids: &[i64]) -> Option<Response<Body>> {
    if !c.p.is_gm && c.p.role.as_deref() != Some("assistant") {
        return None;
    }
    let wid = c.world_id()?;
    let f = c.form()?;
    let next = opt(&f, "next", "/");
    let dest = if next.starts_with('/') && !next.starts_with("//") { next } else { "/" };
    let g = strip(opt(&f, "group_id", ""));
    let valid = !g.is_empty() && g.len() <= 15 && g.bytes().all(|b| b.is_ascii_digit()) && g.parse::<i64>().ok().map_or(false, |gid| group_of_world(c, wid, gid).is_some());
    let mut r = redirect(dest)?;
    let cookie = if valid {
        format!("active_group={g}; Max-Age=31536000; Path=/; SameSite=lax")
    } else {
        "active_group=\"\"; expires=Thu, 01 Jan 1970 00:00:00 GMT; Max-Age=0; Path=/; SameSite=lax".to_string()
    };
    r.headers_mut().append(header::SET_COOKIE, cookie.parse().ok()?);
    Some(r)
}

pub(super) fn groups_assign(c: &mut Ctx, ids: &[i64]) -> Option<Response<Body>> {
    let wid = groups_gm_world(c)?;
    let f = c.form()?;
    let m = membership(c, wid, ids[0])?;
    let raw = strip(opt(&f, "group_id", ""));
    let gid = if raw.is_empty() {
        Sql::Null
    } else {
        if !raw.bytes().all(|b| b.is_ascii_digit()) || raw.len() > 15 {
            return None;
        }
        let gid: i64 = raw.parse().ok()?;
        group_of_world(c, wid, gid)?;
        Sql::Integer(gid)
    };
    orm::update(&c.db, "world_memberships", m, &[("group_id", gid.clone())])?;
    // groups.follow_member: a player's characters move with them
    c.db.execute("UPDATE main.player_characters SET group_id = ?1 WHERE world_id = ?2 AND owner_user_id = ?3", rusqlite::params![gid, wid, ids[0]]).ok()?;
    resync_groups(&c.db, wid)?;
    redirect("/groups")
}
