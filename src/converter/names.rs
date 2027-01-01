//! Iteration variables that differ only in case from a name read inside
//! their comprehension (SPEC.md, "JSON lists", "Two names that differ only in
//! case, both read").
//!
//! PostgreSQL folds unquoted names to lower case, and SQLite, DuckDB, Spark
//! and BigQuery resolve aliases, columns or lambda names without regard to
//! case, so in `["x"].exists(Y, doc.labels.exists(y, y == Y))` the inner `y`
//! would hide the outer `Y`. Such a variable is renamed, before conversion,
//! to the first free generated name, `y_1`, `y_2`, ...: one that equals,
//! ignoring ASCII case, no variable of the environment, no iteration variable
//! of the expression and no name generated before it. A variable written with
//! a column name (`Options::column_alias`) is that name, compared ignoring
//! case and exactly too. A generated name longer than the dialect's limit
//! for an alias (`SqlDialect::max_alias_length`) has its base truncated to
//! leave room for the suffix. A CEL name already past that limit, or a
//! reserved word, is kept, and conversion refuses it (SPEC.md, "Limits",
//! "Identifier length").

use std::collections::{HashMap, HashSet};

use cel::IdedExpr;
use cel::common::ast::{EntryExpr, Expr};

use super::{Converter, MAX_COMPREHENSION_DEPTH};

impl Converter {
    /// `root` with every such iteration variable renamed, or `None` where
    /// none is. A first pass over the whole expression looks for two names
    /// that differ only in case; nearly every expression has none, and is
    /// converted as it is.
    pub(super) fn rename_case_collisions(&self, root: &IdedExpr) -> Option<IdedExpr> {
        let mut spellings: HashMap<String, HashSet<&str>> = HashMap::new();
        let mut iter_vars: HashSet<String> = HashSet::new();
        each_node(root, &mut |e| match &e.expr {
            Expr::Ident(name) => {
                spellings
                    .entry(name.to_ascii_lowercase())
                    .or_default()
                    .insert(name);
            }
            Expr::Comprehension(c) => {
                for v in std::iter::once(&c.iter_var).chain(c.iter_var2.as_ref()) {
                    spellings
                        .entry(v.to_ascii_lowercase())
                        .or_default()
                        .insert(v);
                    iter_vars.insert(v.to_ascii_lowercase());
                }
            }
            _ => {}
        });
        // A variable written with a column name (Options::column_alias) is
        // that name in SQL, compared ignoring case and exactly too.
        let alias_taken = self
            .opts
            .column_aliases
            .iter()
            .any(|(_, column)| iter_vars.contains(&column.to_ascii_lowercase()));
        if !alias_taken && spellings.values().all(|s| s.len() < 2) {
            return None;
        }
        let mut renamed = root.clone();
        let mut generated = HashSet::new();
        let mut changed = false;
        self.rename_in(&mut renamed, 0, 0, &iter_vars, &mut generated, &mut changed);
        changed.then_some(renamed)
    }

    /// Renames the iteration variables of `e` and of the comprehensions in
    /// it, outer before inner; `nesting` is the number of comprehension
    /// bodies around `e`. Stops below the depth limit, and below the
    /// comprehension nesting limit, which conversion then reports: each node
    /// is read by at most that many enclosing comprehensions, so the pass is
    /// linear.
    fn rename_in(
        &self,
        e: &mut IdedExpr,
        depth: usize,
        nesting: usize,
        iter_vars: &HashSet<String>,
        generated: &mut HashSet<String>,
        changed: &mut bool,
    ) {
        if depth > self.opts.max_depth || nesting > MAX_COMPREHENSION_DEPTH {
            return;
        }
        let is_comprehension = matches!(e.expr, Expr::Comprehension(_));
        if let Expr::Comprehension(c) = &mut e.expr {
            let var = c.iter_var.clone();
            let mut bound = vec![var.as_str(), c.accu_var.as_str()];
            bound.extend(c.iter_var2.as_deref());
            // A name read free is another spelling of `var`, or written
            // with a column name that is `var` ignoring case.
            let collides = |n: &str| {
                (n != var && n.eq_ignore_ascii_case(&var))
                    || self
                        .opts
                        .column_aliases
                        .iter()
                        .any(|(a, column)| a == n && column.eq_ignore_ascii_case(&var))
            };
            let reads_other_spelling = [&c.loop_cond, &c.loop_step, &c.result]
                .into_iter()
                .any(|body| reads_free(body, &bound, &collides));
            // A CEL name past the limit or a reserved word is refused when
            // the comprehension is converted; renaming it would hide that.
            let limit = self.d.max_alias_length();
            let refused = self.d.validate_iteration_variable(&var).is_err();
            if reads_other_spelling && !refused {
                let name = (1..)
                    .map(|n| generated_name(&var, n, limit))
                    .find(|g| {
                        let lower = g.to_ascii_lowercase();
                        !self.names_environment_variable(g)
                            && !iter_vars.contains(&lower)
                            && !generated.contains(&lower)
                    })
                    .expect("a free name");
                generated.insert(name.to_ascii_lowercase());
                for body in [&mut c.loop_cond, &mut c.loop_step, &mut c.result] {
                    rename_free(body, &var, &name);
                }
                c.iter_var = name;
                *changed = true;
            }
        }
        for (i, child) in children_mut(e).into_iter().enumerate() {
            // A comprehension's range and start, then its body.
            let inner = nesting + usize::from(is_comprehension && i >= 2);
            self.rename_in(child, depth + 1, inner, iter_vars, generated, changed);
        }
    }
}

/// `{var}_{n}`, its base truncated so that the whole is at most `limit`
/// bytes (0 for no limit). A CEL identifier is ASCII; the cut is made at a
/// character all the same.
fn generated_name(var: &str, n: usize, limit: usize) -> String {
    let suffix = format!("_{n}");
    let mut base = var;
    if limit > 0 && var.len() + suffix.len() > limit {
        let mut end = limit.saturating_sub(suffix.len()).max(1).min(var.len());
        while !var.is_char_boundary(end) {
            end -= 1;
        }
        base = &var[..end];
    }
    format!("{base}{suffix}")
}

/// Calls `f` on every node of `root`, with an explicit stack.
fn each_node<'a>(root: &'a IdedExpr, f: &mut dyn FnMut(&'a IdedExpr)) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        f(e);
        stack.extend(children(e));
    }
}

/// The operands of `e`.
pub(super) fn children(e: &IdedExpr) -> Vec<&IdedExpr> {
    match &e.expr {
        Expr::Select(s) => vec![&s.operand],
        Expr::Call(c) => c.target.as_deref().into_iter().chain(&c.args).collect(),
        Expr::List(l) => l.elements.iter().collect(),
        Expr::Map(m) => entries(&m.entries),
        Expr::Struct(s) => entries(&s.entries),
        Expr::Comprehension(c) => vec![
            &c.iter_range,
            &c.accu_init,
            &c.loop_cond,
            &c.loop_step,
            &c.result,
        ],
        _ => Vec::new(),
    }
}

fn entries(entries: &[cel::common::ast::IdedEntryExpr]) -> Vec<&IdedExpr> {
    entries
        .iter()
        .flat_map(|entry| match &entry.expr {
            EntryExpr::MapEntry(me) => vec![&me.key, &me.value],
            EntryExpr::StructField(sf) => vec![&sf.value],
        })
        .collect()
}

/// The operands of `e`, to change.
pub(super) fn children_mut(e: &mut IdedExpr) -> Vec<&mut IdedExpr> {
    match &mut e.expr {
        Expr::Select(s) => vec![&mut *s.operand],
        Expr::Call(c) => c
            .target
            .as_deref_mut()
            .into_iter()
            .chain(c.args.iter_mut())
            .collect(),
        Expr::List(l) => l.elements.iter_mut().collect(),
        Expr::Map(m) => entries_mut(&mut m.entries),
        Expr::Struct(s) => entries_mut(&mut s.entries),
        Expr::Comprehension(c) => vec![
            &mut c.iter_range,
            &mut c.accu_init,
            &mut c.loop_cond,
            &mut c.loop_step,
            &mut c.result,
        ],
        _ => Vec::new(),
    }
}

fn entries_mut(entries: &mut [cel::common::ast::IdedEntryExpr]) -> Vec<&mut IdedExpr> {
    entries
        .iter_mut()
        .flat_map(|entry| match &mut entry.expr {
            EntryExpr::MapEntry(me) => vec![&mut me.key, &mut me.value],
            EntryExpr::StructField(sf) => vec![&mut sf.value],
        })
        .collect()
}

/// Whether `root` reads, free (not bound by `bound` or by a comprehension
/// inside it), a name for which `matches` holds. Explicit stack.
fn reads_free(root: &IdedExpr, bound: &[&str], matches: &dyn Fn(&str) -> bool) -> bool {
    // Each node with the names bound around it, shared by its operands.
    let mut stack: Vec<(&IdedExpr, std::rc::Rc<Vec<&str>>)> =
        vec![(root, std::rc::Rc::new(bound.to_vec()))];
    while let Some((e, scope)) = stack.pop() {
        match &e.expr {
            Expr::Ident(name) => {
                if !scope.contains(&name.as_str()) && matches(name) {
                    return true;
                }
            }
            Expr::Comprehension(c) => {
                stack.push((&c.iter_range, scope.clone()));
                stack.push((&c.accu_init, scope.clone()));
                let mut inner = (*scope).clone();
                inner.push(&c.iter_var);
                inner.push(&c.accu_var);
                inner.extend(c.iter_var2.as_deref());
                let inner = std::rc::Rc::new(inner);
                for body in [&c.loop_cond, &c.loop_step, &c.result] {
                    stack.push((body, inner.clone()));
                }
            }
            _ => stack.extend(children(e).into_iter().map(|x| (x, scope.clone()))),
        }
    }
    false
}

/// Renames the free uses of `from` in `root` to `to`, leaving those inside a
/// comprehension that binds `from` again. Explicit stack.
fn rename_free(root: &mut IdedExpr, from: &str, to: &str) {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if !matches!(e.expr, Expr::Ident(_) | Expr::Comprehension(_)) {
            stack.extend(children_mut(e));
            continue;
        }
        match &mut e.expr {
            Expr::Ident(name) if name == from => *name = to.to_string(),
            Expr::Comprehension(c) => {
                let rebinds = c.iter_var == from
                    || c.accu_var == from
                    || c.iter_var2.as_deref() == Some(from);
                stack.push(&mut c.iter_range);
                stack.push(&mut c.accu_init);
                if !rebinds {
                    stack.push(&mut c.loop_cond);
                    stack.push(&mut c.loop_step);
                    stack.push(&mut c.result);
                }
            }
            _ => {}
        }
    }
}
