//! The reserved words of each dialect: SPEC.md's appendix "Reserved words"
//! (conformance suite v0.30.0), word for word.
//!
//! A field name (the SQL name of a variable's column, after column aliases,
//! or a field of a row-typed variable) or an iteration variable on its
//! dialect's list, ignoring ASCII case, is refused with `invalid-field-name`;
//! a word off the list is accepted unless another rule refuses it. Each list
//! is sorted, so a lookup is a binary search. `tests` checks the lists
//! against `conformance/SPEC.md`, the suite's SPEC copied in by
//! `scripts/sync-conformance.sh`.

/// PostgreSQL: 101 words (SPEC.md, "Reserved words", "PostgreSQL").
#[rustfmt::skip]
pub(crate) const POSTGRESQL: &[&str] = &[
    "all", "analyse", "analyze", "and", "any", "array", "as", "asc", "asymmetric", "authorization",
    "binary", "both", "case", "cast", "check", "collate", "collation", "column", "concurrently",
    "constraint", "create", "cross", "current_catalog", "current_date", "current_role",
    "current_schema", "current_time", "current_timestamp", "current_user", "default", "deferrable",
    "desc", "distinct", "do", "else", "end", "except", "false", "fetch", "for", "foreign",
    "freeze", "from", "full", "grant", "group", "having", "ilike", "in", "initially", "inner",
    "intersect", "into", "is", "isnull", "join", "lateral", "leading", "left", "like", "limit",
    "localtime", "localtimestamp", "natural", "not", "notnull", "null", "offset", "on", "only",
    "or", "order", "outer", "overlaps", "placing", "primary", "references", "returning", "right",
    "select", "session_user", "similar", "some", "symmetric", "system_user", "table",
    "tablesample", "then", "to", "trailing", "true", "union", "unique", "user", "using",
    "variadic", "verbose", "when", "where", "window", "with",
];

/// MySQL: 264 words (SPEC.md, "Reserved words", "MySQL").
#[rustfmt::skip]
pub(crate) const MYSQL: &[&str] = &[
    "accessible", "add", "all", "alter", "analyze", "and", "as", "asc", "asensitive", "before",
    "between", "bigint", "binary", "blob", "both", "by", "call", "cascade", "case", "change",
    "char", "character", "check", "collate", "column", "condition", "constraint", "continue",
    "convert", "create", "cross", "cube", "cume_dist", "current_date", "current_time",
    "current_timestamp", "current_user", "cursor", "database", "databases", "day_hour",
    "day_microsecond", "day_minute", "day_second", "dec", "decimal", "declare", "default",
    "delayed", "delete", "dense_rank", "desc", "describe", "deterministic", "distinct",
    "distinctrow", "div", "double", "drop", "dual", "each", "else", "elseif", "empty", "enclosed",
    "escaped", "except", "exists", "exit", "explain", "false", "fetch", "first_value", "float",
    "float4", "float8", "for", "force", "foreign", "from", "fulltext", "function", "generated",
    "get", "grant", "group", "grouping", "groups", "having", "high_priority", "hour_microsecond",
    "hour_minute", "hour_second", "if", "ignore", "in", "index", "infile", "inner", "inout",
    "insensitive", "insert", "int", "int1", "int2", "int3", "int4", "int8", "integer", "intersect",
    "interval", "into", "io_after_gtids", "io_before_gtids", "is", "iterate", "join", "json_table",
    "key", "keys", "kill", "lag", "last_value", "lateral", "lead", "leading", "leave", "left",
    "like", "limit", "linear", "lines", "load", "localtime", "localtimestamp", "lock", "long",
    "longblob", "longtext", "loop", "low_priority", "master_bind", "master_ssl_verify_server_cert",
    "match", "maxvalue", "mediumblob", "mediumint", "mediumtext", "middleint",
    "minute_microsecond", "minute_second", "mod", "modifies", "natural", "no_write_to_binlog",
    "not", "nth_value", "ntile", "null", "numeric", "of", "on", "optimize", "optimizer_costs",
    "option", "optionally", "or", "order", "out", "outer", "outfile", "over", "partition",
    "percent_rank", "precision", "primary", "procedure", "purge", "qualify", "range", "rank",
    "read", "read_write", "reads", "real", "recursive", "references", "regexp", "release",
    "rename", "repeat", "replace", "require", "resignal", "restrict", "return", "revoke", "right",
    "rlike", "row", "row_number", "rows", "schema", "schemas", "second_microsecond", "select",
    "sensitive", "separator", "set", "show", "signal", "smallint", "spatial", "specific", "sql",
    "sql_big_result", "sql_calc_found_rows", "sql_small_result", "sqlexception", "sqlstate",
    "sqlwarning", "ssl", "starting", "stored", "straight_join", "system", "table", "tablesample",
    "terminated", "then", "tinyblob", "tinyint", "tinytext", "to", "trailing", "trigger", "true",
    "undo", "union", "unique", "unlock", "unsigned", "update", "usage", "use", "using", "utc_date",
    "utc_time", "utc_timestamp", "values", "varbinary", "varchar", "varcharacter", "varying",
    "virtual", "when", "where", "while", "window", "with", "write", "xor", "year_month",
    "zerofill",
];

/// SQLite: 63 words (SPEC.md, "Reserved words", "SQLite").
#[rustfmt::skip]
pub(crate) const SQLITE: &[&str] = &[
    "add", "all", "alter", "and", "as", "autoincrement", "between", "case", "cast", "check",
    "collate", "commit", "constraint", "create", "current_date", "current_time",
    "current_timestamp", "default", "deferrable", "delete", "distinct", "drop", "else", "escape",
    "except", "exists", "foreign", "from", "group", "having", "in", "index", "insert", "intersect",
    "into", "is", "isnull", "join", "limit", "not", "nothing", "notnull", "null", "on", "or",
    "order", "primary", "raise", "references", "returning", "select", "set", "table", "then", "to",
    "transaction", "union", "unique", "update", "using", "values", "when", "where",
];

/// DuckDB: 105 words (SPEC.md, "Reserved words", "DuckDB").
#[rustfmt::skip]
pub(crate) const DUCKDB: &[&str] = &[
    "all", "analyse", "analyze", "and", "anti", "any", "array", "as", "asc", "asof", "asymmetric",
    "at", "authorization", "binary", "both", "by", "case", "cast", "check", "collate", "collation",
    "column", "concurrently", "constraint", "create", "cross", "default", "deferrable", "desc",
    "describe", "distinct", "do", "else", "end", "except", "false", "fetch", "for", "foreign",
    "freeze", "from", "full", "glob", "group", "having", "ilike", "in", "initially", "inner",
    "intersect", "into", "is", "isnull", "join", "lambda", "lateral", "leading", "left", "like",
    "limit", "natural", "not", "notnull", "null", "offset", "on", "only", "or", "order", "outer",
    "overlaps", "pivot", "pivot_longer", "pivot_wider", "placing", "positional", "primary",
    "qualify", "references", "returning", "right", "select", "semi", "show", "similar", "some",
    "summarize", "symmetric", "table", "tablesample", "then", "to", "trailing", "true", "union",
    "unique", "unpack", "unpivot", "using", "variadic", "verbose", "when", "where", "window",
    "with",
];

/// BigQuery: 97 words (SPEC.md, "Reserved words", "BigQuery").
#[rustfmt::skip]
pub(crate) const BIGQUERY: &[&str] = &[
    "all", "and", "any", "array", "as", "asc", "assert_rows_modified", "at", "between", "by",
    "case", "cast", "collate", "contains", "create", "cross", "cube", "current", "default",
    "define", "desc", "distinct", "else", "end", "enum", "escape", "except", "exclude", "exists",
    "extract", "false", "fetch", "following", "for", "from", "full", "graph_table", "group",
    "grouping", "groups", "hash", "having", "if", "ignore", "in", "inner", "intersect", "interval",
    "into", "is", "join", "lateral", "left", "like", "limit", "lookup", "merge", "natural", "new",
    "no", "not", "null", "nulls", "of", "on", "or", "order", "outer", "over", "partition",
    "preceding", "proto", "qualify", "range", "recursive", "respect", "right", "rollup", "rows",
    "select", "set", "some", "struct", "tablesample", "then", "to", "treat", "true", "unbounded",
    "union", "unnest", "using", "when", "where", "window", "with", "within",
];

/// Spark: 83 words (SPEC.md, "Reserved words", "Spark").
#[rustfmt::skip]
pub(crate) const SPARK: &[&str] = &[
    "all", "and", "any", "as", "authorization", "both", "call", "case", "cast", "check", "collate",
    "collation", "collations", "column", "constraint", "create", "cross", "current_date",
    "current_path", "current_schema", "current_time", "current_timestamp", "current_user",
    "distinct", "else", "end", "escape", "except", "execute", "false", "fetch", "filter", "for",
    "foreign", "from", "full", "grant", "group", "having", "in", "inner", "intersect", "into",
    "is", "join", "lateral", "leading", "left", "localtime", "natural", "not", "null", "offset",
    "on", "only", "or", "order", "outer", "overlaps", "percentile_cont", "percentile_disc",
    "primary", "recursive", "references", "right", "select", "session_user", "some", "sql",
    "table", "then", "time", "to", "trailing", "union", "unique", "unknown", "user", "using",
    "when", "where", "with", "within",
];

/// OpenSearch: 163 words (SPEC.md, "Reserved words", "OpenSearch").
#[rustfmt::skip]
pub(crate) const OPENSEARCH: &[&str] = &[
    "all", "allow_leading_wildcard", "analyze_wildcard", "analyzer", "and", "as", "asc",
    "auto_generate_synonyms_phrase_query", "between", "boolean", "boost", "by", "case",
    "case_insensitive", "cast", "columns", "cross", "cutoff_frequency", "date_histogram",
    "day_hour", "day_microsecond", "day_minute", "day_second", "default_field", "default_operator",
    "delete", "dense_rank", "desc", "describe", "distinct", "div", "double", "else",
    "enable_position_increments", "end", "escape", "exclude", "exists", "extended_stats",
    "extract", "false", "fields", "filter", "flags", "float", "from", "fuzziness",
    "fuzzy_max_expansions", "fuzzy_prefix_length", "fuzzy_rewrite", "fuzzy_transpositions",
    "geo_bounding_box", "geo_cell", "geo_distance", "geo_distance_range", "geo_intersects",
    "geo_polygon", "get_format", "group", "having", "highlight", "histogram", "hour_microsecond",
    "hour_minute", "hour_second", "in", "in_terms", "include", "inner", "int", "integer",
    "interval", "is", "join", "lenient", "like", "limit", "long", "low_freq_operator", "match",
    "match_bool_prefix", "match_phrase", "match_phrase_prefix", "match_query", "matchphrase",
    "matchphrasequery", "matchquery", "max_determinized_states", "max_expansions",
    "minimum_should_match", "minus", "minute_microsecond", "minute_second", "missing",
    "multi_match", "multimatch", "multimatchquery", "natural", "not", "null", "nulls", "offset",
    "on", "operator", "or", "order", "outer", "over", "partition", "percentile",
    "percentile_approx", "percentiles", "phrase_slop", "position", "post_tags", "pre_tags",
    "prefix_length", "query", "query_string", "quote_analyzer", "quote_field_suffix", "range",
    "rank", "regexp", "regexp_query", "reverse_nested", "rewrite", "row_number", "score",
    "score_query", "scorequery", "second_microsecond", "select", "show", "simple_query_string",
    "slop", "stats", "std", "stddev", "stddev_pop", "stddev_samp", "string", "tables", "term",
    "terms", "then", "tie_breaker", "time_zone", "timestampadd", "timestampdiff", "tophits",
    "true", "union", "using", "var_pop", "var_samp", "variance", "when", "where", "wildcard_query",
    "wildcardquery", "year_month", "zero_terms_query",
];

/// Whether `name` is on `list`, ignoring ASCII case.
pub(crate) fn contains(list: &[&str], name: &str) -> bool {
    // No word is longer than this; a longer name is not looked up.
    if name.len() > 64 {
        return false;
    }
    list.binary_search(&name.to_ascii_lowercase().as_str())
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lists of the appendix "Reserved words" of `conformance/SPEC.md`,
    /// by dialect heading: each `### Dialect` and the words of its `text`
    /// block.
    /// `None` outside the repository (the packaged crate holds no
    /// `conformance/`).
    fn spec_lists() -> Option<Vec<(String, Vec<String>)>> {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/conformance");
        if !std::path::Path::new(dir).is_dir() {
            return None;
        }
        let spec = std::fs::read_to_string(format!("{dir}/SPEC.md")).expect("conformance/SPEC.md");
        let start = spec.find("\n## Reserved words\n").expect("the appendix");
        let rest = &spec[start + 1..];
        let section = match rest[3..].find("\n## ") {
            Some(end) => &rest[..end + 3],
            None => rest,
        };
        let mut lists = Vec::new();
        for part in section.split("\n### ").skip(1) {
            let name = part.lines().next().unwrap_or_default().trim().to_string();
            let block = part
                .split_once("```text\n")
                .and_then(|(_, b)| b.split_once("```"))
                .map(|(b, _)| b)
                .unwrap_or_else(|| panic!("no list for {name}"));
            lists.push((name, block.split_whitespace().map(str::to_string).collect()));
        }
        Some(lists)
    }

    #[test]
    fn lists_equal_spec_appendix() {
        let ours: &[(&str, &[&str])] = &[
            ("PostgreSQL", POSTGRESQL),
            ("MySQL", MYSQL),
            ("SQLite", SQLITE),
            ("DuckDB", DUCKDB),
            ("BigQuery", BIGQUERY),
            ("Spark", SPARK),
            ("OpenSearch", OPENSEARCH),
        ];
        let Some(spec) = spec_lists() else {
            return;
        };
        let names: Vec<&str> = spec.iter().map(|(n, _)| n.as_str()).collect();
        let expected: Vec<&str> = ours.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, expected, "the appendix's dialects");
        for ((name, words), (_, list)) in spec.iter().zip(ours) {
            let mut words: Vec<&str> = words.iter().map(String::as_str).collect();
            words.sort_unstable();
            assert_eq!(&words, list, "{name}'s reserved words differ from SPEC.md");
        }
    }

    #[test]
    fn lists_are_sorted_lowercase_and_unique() {
        for list in [
            POSTGRESQL, MYSQL, SQLITE, DUCKDB, BIGQUERY, SPARK, OPENSEARCH,
        ] {
            assert!(list.windows(2).all(|w| w[0] < w[1]));
            assert!(
                list.iter()
                    .all(|w| w.len() <= 64 && *w == w.to_ascii_lowercase())
            );
        }
    }

    #[test]
    fn lookup_ignores_ascii_case() {
        assert!(contains(POSTGRESQL, "System_User"));
        assert!(contains(OPENSEARCH, "SCORE"));
        assert!(!contains(SPARK, "hour"));
        assert!(!contains(SQLITE, "key"));
        assert!(!contains(POSTGRESQL, &"a".repeat(100)));
    }
}
