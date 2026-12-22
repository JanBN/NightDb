//! Instruments top-level expression statements of a Mongo JS script, so that every
//! statement which touches the database yields its own result.
//!
//! Code is only inserted within existing lines, so debugger breakpoints and error
//! line numbers stay valid.

use std::ops::ControlFlow;

use boa_ast::{
    Declaration, Expression, Position, Spanned, StatementListItem,
    expression::literal::LiteralKind,
    scope::Scope,
    statement::Statement,
    visitor::{VisitWith, Visitor},
};
use boa_interner::Interner;
use boa_parser::{Parser, Source};

pub(crate) struct Instrumented {
    pub(crate) source: String,
    /// The script ends in `if` / `for` / a block, whose completion value is a result too.
    pub(crate) ends_in_compound: bool,
}

/// Wraps each top-level expression statement `expr` as
/// `__ndb_out(__ndb_mark(),<is_last>,(expr))`.
///
/// Returns `None` when the script cannot be parsed; it then runs unchanged.
pub(crate) fn instrument_statements(script: &str) -> Option<Instrumented> {
    let (items, line_offset) = parse_items(script)?;
    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(script.match_indices('\n').map(|(i, _)| i + 1))
        .collect();
    let offset = |pos: Position| -> Option<usize> {
        let line = (pos.line_number() as usize).checked_sub(1 + line_offset)?;
        let start = *line_starts.get(line)?;
        let column = pos.column_number() as usize - 1;
        let rest = &script[start..];
        Some(start + rest.char_indices().nth(column).map_or(rest.len(), |(i, _)| i))
    };

    let mut source = String::with_capacity(script.len() + items.len() * 40);
    let mut copied = 0;
    for (index, item) in items.iter().enumerate() {
        let StatementListItem::Statement(stmt) = item else {
            continue;
        };
        let Statement::Expression(expr) = stmt.as_ref() else {
            continue;
        };
        // Keep directives such as "use strict" intact.
        if matches!(expr, Expression::Literal(l) if matches!(l.kind(), LiteralKind::String(_))) {
            continue;
        }
        let mut extent = Extent(expr.span().start(), expr.span().end());
        let _ = extent.visit_expression(expr);
        let (Some(start), Some(end)) = (offset(extent.0), offset(extent.1)) else {
            continue;
        };
        if start < copied || end <= start || !ends_statement(&script[end..]) {
            continue;
        }
        source.push_str(&script[copied..start]);
        source.push_str("__ndb_out(__ndb_mark(),");
        source.push_str(if index + 1 == items.len() {
            "true,("
        } else {
            "false,("
        });
        source.push_str(&script[start..end]);
        source.push_str("))");
        copied = end;
    }
    source.push_str(&script[copied..]);

    let ends_in_compound = matches!(
        items.last(),
        Some(StatementListItem::Statement(s)) if !matches!(s.as_ref(), Statement::Expression(_))
    );
    Some(Instrumented {
        source,
        ends_in_compound,
    })
}

/// Source range of an expression. The parser's span of a call starts at its
/// argument list, so the range has to include all nested expressions.
struct Extent(Position, Position);

impl<'ast> Visitor<'ast> for Extent {
    type BreakTy = ();

    fn visit_expression(&mut self, expr: &'ast Expression) -> ControlFlow<()> {
        self.0 = self.0.min(expr.span().start());
        self.1 = self.1.max(expr.span().end());
        expr.visit_with(self)
    }
}

/// Parses the script, returning its top-level items and the number of lines
/// that were prepended to make it parse.
fn parse_items(script: &str) -> Option<(Vec<StatementListItem>, usize)> {
    let mut interner = Interner::default();
    if let Ok(parsed) = Parser::new(Source::from_bytes(script))
        .parse_script(&Scope::new_global(), &mut interner)
    {
        return Some((parsed.statements().statements().to_vec(), 0));
    }
    // Top-level `await` / `return` are only valid inside a function body.
    let wrapped = format!("async function __ndb_main() {{\n{script}\n}}");
    let parsed = Parser::new(Source::from_bytes(&wrapped))
        .parse_script(&Scope::new_global(), &mut interner)
        .ok()?;
    match parsed.statements().statements() {
        [StatementListItem::Declaration(decl)] => match decl.as_ref() {
            Declaration::AsyncFunctionDeclaration(f) => {
                Some((f.body().statements().to_vec(), 1))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Whether the text following an expression really terminates the statement.
/// Guards against wrapping only a part of an expression.
fn ends_statement(mut rest: &str) -> bool {
    loop {
        rest = rest.trim_start_matches([' ', '\t', '\r']);
        if let Some(comment) = rest.strip_prefix("/*") {
            let Some(end) = comment.find("*/") else {
                return false;
            };
            rest = &comment[end + 2..];
            continue;
        }
        return rest.is_empty()
            || rest.starts_with([';', '\n', '}'])
            || rest.starts_with("//");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(script: &str) -> String {
        instrument_statements(script).expect("parses").source
    }

    #[test]
    fn wraps_only_expression_statements() {
        assert_eq!(
            run("const ids = [1];\n// záloha\ndb.a.find({ _id: { $in: ids } });\ndb.a.updateMany(\n  {},\n  { $set: { x: \"č\" } }\n);\ndb.a.countDocuments({})"),
            "const ids = [1];\n// záloha\n__ndb_out(__ndb_mark(),false,(db.a.find({ _id: { $in: ids } })));\n__ndb_out(__ndb_mark(),false,(db.a.updateMany(\n  {},\n  { $set: { x: \"č\" } }\n)));\n__ndb_out(__ndb_mark(),true,(db.a.countDocuments({})))"
        );
    }

    #[test]
    fn wraps_whole_expressions() {
        for expr in [
            "db.a.find().sort({ a: 1 }).limit(2)",
            "db.a.find().toArray().length",
            "x = 1",
            "a + b * 2",
            "(a + b)",
            "[1, 2].forEach(v => v)",
            "c ? d : e",
            "new Date()",
            "x++",
            "db[\"a\"].find()",
            "a?.b()",
            "`t${a}`",
        ] {
            assert_eq!(
                run(&format!("{expr};")),
                format!("__ndb_out(__ndb_mark(),true,({expr}));")
            );
        }
    }

    #[test]
    fn handles_top_level_await_and_compound_tail() {
        assert_eq!(
            run("await f();\r\ng()"),
            "__ndb_out(__ndb_mark(),false,(await f()));\r\n__ndb_out(__ndb_mark(),true,(g()))"
        );
        assert!(instrument_statements("if (a) { b() }").unwrap().ends_in_compound);
        assert!(!instrument_statements("const a = 1").unwrap().ends_in_compound);
        assert!(instrument_statements("db.a.find(").is_none());
    }
}
