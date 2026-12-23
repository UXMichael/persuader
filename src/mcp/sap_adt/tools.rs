//! The SAP ADT tools: definitions (name, description, JSON schema) and their
//! implementations on top of [`AdtClient`].
//!
//! The set is ported from the language model tools of the VS Code extension
//! "ABAP remote filesystem" (`abapfs_*`, <https://github.com/marcellourbani/vscode_abap_remote_fs>),
//! limited to the tools that talk to the ADT REST API. Tools that need VS Code
//! itself (editors, webviews, the debugger, Playwright tests, Copilot
//! sub-agents, repository workflows) have no counterpart in a terminal agent.
//! Names drop the `abapfs_` prefix because persuader exposes them as
//! `sap_adt__<tool>` anyway; there is no `connectionId` because one system is
//! configured. The extension is under the MIT license, see `THIRD-PARTY-NOTICES.md`.

use super::client::{AdtClient, Call, Session, adt_path, status_of};
use super::xml;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use reqwest::StatusCode;
use serde_json::{Map, Value, json};
use std::fmt::Write as _;
use tokio::sync::Mutex;

/// Object types offered in the schemas (`FUNC` is a function module).
const OBJECT_TYPES: [&str; 22] = [
    "CLAS", "INTF", "PROG", "FUNC", "FUGR", "TABL", "DTEL", "DOMA", "DDLS", "DCLS", "BDEF", "SRVD",
    "SRVB", "TTYP", "VIEW", "MSAG", "DEVC", "TRAN", "ENQU", "XSLT", "ENHO", "SHLP",
];

/// Preferred types when a name exists as several objects (e.g. a class and
/// its same-named function group), most source-like first.
const TYPE_PRIORITY: [&str; 10] = [
    "CLAS/OC", "INTF/OI", "PROG/P", "FUGR/FF", "PROG/I", "DDLS/DF", "BDEF/BDO", "TABL/DT",
    "FUGR/F", "DTEL/DE",
];

/// Value of `usedObjectSet` that selects the objects of the last ATC run.
const ATC_LAST_RUN: &str = "99999999999999999999999999999999";

const SQL_SYNTAX: &str = include_str!("sql_syntax.md");

/// State shared by all tool calls.
pub struct Adt {
    pub client: AdtClient,
    /// Whether `replace_string_in_abap_object` is offered.
    pub edit: bool,
    /// Serializes the lock/save/unlock sequence of edits.
    edit_lock: Mutex<()>,
}

impl Adt {
    pub fn new(client: AdtClient, edit: bool) -> Self {
        Self {
            client,
            edit,
            edit_lock: Mutex::new(()),
        }
    }
}

/// Name, description and input schema of every tool.
pub fn definitions(edit: bool) -> Vec<(&'static str, &'static str, Value)> {
    let object_type = json!({
        "type": "string",
        "description": "Optional object type to resolve ambiguous names, e.g. CLAS, INTF, PROG, FUNC (function module), FUGR, TABL, DTEL, DOMA, DDLS (CDS view). Full ADT types such as PROG/I or CLAS/OC work too.",
        "examples": OBJECT_TYPES,
    });
    let object_name = json!({"type": "string", "description": "Name of the ABAP object, e.g. ZCL_SALES_ORDER or /ABC/REPORT."});
    let uri = json!({"type": "string", "description": "ADT URI of the object instead of objectName, e.g. /sap/bc/adt/programs/programs/ztest (from search results)."});
    let version = json!({"type": "string", "enum": ["active", "inactive"], "description": "Source version. Read `inactive` before editing: edits apply to the inactive version, which is the active one when nothing is pending."});
    let mut tools = vec![
        (
            "search_objects",
            "Search ABAP repository objects by name pattern (wildcard *). Verify that classes, function modules, tables etc. exist before using them in generated code: training data is often outdated. Unbounded patterns such as Z* or * are rejected because the result limit makes them incomplete; use e.g. Z*INVOICE* or provide types.",
            json!({"type": "object", "properties": {
                "pattern": {"type": "string", "description": "Name pattern, e.g. BAPI_SALESORDER*, *CUSTOMER*, ZCL_*ORDER*."},
                "types": {"type": "array", "items": {"type": "string"}, "description": "Optional object types to search for (see objectType)."},
                "maxResults": {"type": "integer", "default": 20, "maximum": 200}
            }, "required": ["pattern"]}),
        ),
        (
            "get_object_source",
            "Read the source code of an ABAP object (report, include, class, interface, function module, CDS view, table, ...). Returns the whole source unless startLine/lineCount or methodName narrow it. Read exact signatures before calling methods or function modules; never guess parameters.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri, "version": version,
                "include": {"type": "string", "enum": ["main", "definitions", "implementations", "macros", "testclasses"], "description": "Classes only: which include to read (default main, the global class)."},
                "methodName": {"type": "string", "description": "Classes only: return just METHOD <name>. ... ENDMETHOD., e.g. CONSTRUCTOR or IF_X~DO."},
                "startLine": {"type": "integer", "default": 1, "description": "First line, 1-based."},
                "lineCount": {"type": "integer", "description": "Number of lines; omit for the rest of the source."}
            }}),
        ),
        (
            "get_object_by_uri",
            "Read any ADT resource by its URI, e.g. a source URI from search results or usages. Source code is returned as text, XML metadata as a compact outline.",
            json!({"type": "object", "properties": {
                "uri": {"type": "string", "description": "ADT URI, e.g. /sap/bc/adt/oo/classes/zcl_x/source/main"},
                "startLine": {"type": "integer", "default": 1}, "lineCount": {"type": "integer"}
            }, "required": ["uri"]}),
        ),
        (
            "get_object_info",
            "Get metadata of an ABAP object: type, description, package, responsible, last change, line count and, for classes, the includes.",
            json!({"type": "object", "properties": {"objectName": object_name, "objectType": object_type, "uri": uri}}),
        ),
        (
            "search_object_source",
            "Search text inside ABAP source on the SAP system (literal, case-insensitive, or regex). objectName may contain * to scan several objects (maxObjects, up to 100); unbounded Z* or Y* patterns are rejected. Tip: regex '^\\s*(CLASS-)?METHODS?\\s+\\w+' with contextLines 0 lists the methods of a class.",
            json!({"type": "object", "properties": {
                "objectName": {"type": "string", "description": "Object name or pattern with *, e.g. ZCL_ORDER* ."},
                "objectType": object_type,
                "searchTerm": {"type": "string"},
                "isRegexp": {"type": "boolean", "default": false},
                "contextLines": {"type": "integer", "default": 3, "maximum": 10},
                "maxObjects": {"type": "integer", "default": 10, "maximum": 100, "description": "Objects to scan when objectName has wildcards."},
                "version": version
            }, "required": ["objectName", "searchTerm"]}),
        ),
        (
            "find_usages",
            "Where-used list of an ABAP object, or of a symbol at line/character in its source (method, attribute, variable). Supports paging, a name filter and source snippets.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "line": {"type": "integer", "description": "1-based line of the symbol in the object's source (with character)."},
                "character": {"type": "integer", "description": "0-based column of the symbol (with line)."},
                "include": {"type": "string", "description": "Classes only: include that line refers to (default main)."},
                "namePattern": {"type": "string", "description": "Only usages in objects matching this pattern, e.g. Z*."},
                "maxResults": {"type": "integer", "default": 50},
                "startIndex": {"type": "integer", "default": 0},
                "includeSnippets": {"type": "boolean", "default": false, "description": "Add the source lines of each usage (slower)."}
            }}),
        ),
        (
            "get_sql_syntax",
            "ABAP SQL syntax guide for run_sql_query (differences from standard SQL). Read it before the first query.",
            json!({"type": "object", "properties": {}}),
        ),
        (
            "run_sql_query",
            "Run an ABAP SQL SELECT on the SAP system (ADT data preview) and return the rows as a table. ABAP SQL differs from standard SQL; see get_sql_syntax. Limit rows with maxRows, not with UP TO n ROWS. Read-only: only SELECT is possible.",
            json!({"type": "object", "properties": {
                "sql": {"type": "string", "description": "e.g. SELECT matnr, mtart FROM mara WHERE mtart = 'FERT'"},
                "maxRows": {"type": "integer", "default": 100, "maximum": 5000}
            }, "required": ["sql"]}),
        ),
        (
            "get_abap_diagnostics",
            "Syntax check of an ABAP object on the SAP system; returns errors and warnings with line numbers. Run it after editing and before activating.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "include": {"type": "string", "description": "Classes only: include to check (default main)."},
                "version": {"type": "string", "enum": ["active", "inactive"], "default": "inactive"}
            }}),
        ),
        (
            "activate_object",
            "Activate ABAP objects, or list the inactive objects of the user (action list_inactive). Activation runs as one batch; returns SAP's messages.",
            json!({"type": "object", "properties": {
                "action": {"type": "string", "enum": ["activate", "list_inactive"], "default": "activate"},
                "objects": {"type": "array", "description": "Objects to activate.", "items": {"type": "object", "properties": {
                    "objectName": {"type": "string"}, "objectType": {"type": "string"}, "uri": {"type": "string"}
                }}},
                "objectName": object_name, "objectType": object_type, "uri": uri
            }}),
        ),
        (
            "run_unit_tests",
            "Run the ABAP Unit tests of an object (class, program, function group) and return passed/failed methods with failure details. Tests run against the active version: activate changes first.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "includeDangerous": {"type": "boolean", "default": false, "description": "Also run tests with risk level dangerous and critical."},
                "includeLong": {"type": "boolean", "default": false, "description": "Also run tests with duration long."}
            }}),
        ),
        (
            "run_atc_analysis",
            "Run ABAP Test Cockpit (ATC) checks on an object and return the findings (priority 1 = error, 2 = warning, 3 = info). Uses the system's default check variant unless variant is given.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "variant": {"type": "string", "description": "ATC check variant, e.g. DEFAULT or ABAP_CLOUD_DEVELOPMENT_DEFAULT."},
                "maxFindings": {"type": "integer", "default": 100}
            }}),
        ),
        (
            "get_object_transport_status",
            "Check the transport (CTS) status of one object: whether it is locked in a transport request (and which), local ($TMP), and which requests SAP proposes. Call it before editing and never invent a transport number.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "packageName": {"type": "string", "description": "Optional package for the check."}
            }}),
        ),
        (
            "manage_transports",
            "Read transport requests: get_user_transports (open and released requests of a user, default the logon user) or get_transport_details (tasks and objects of one request). On older systems without this API, query E070/E071 with run_sql_query.",
            json!({"type": "object", "properties": {
                "action": {"type": "string", "enum": ["get_user_transports", "get_transport_details"]},
                "user": {"type": "string"},
                "transportNumber": {"type": "string", "description": "e.g. DEVK900123"}
            }, "required": ["action"]}),
        ),
        (
            "get_version_history",
            "Version history of an ABAP object: list_versions (date, author, transport), get_version_source (source of version N, 1 = most recent) or compare_versions (unified diff of version1 against version2).",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "include": {"type": "string", "description": "Classes only: include (default main)."},
                "action": {"type": "string", "enum": ["list_versions", "get_version_source", "compare_versions"], "default": "list_versions"},
                "versionNumber": {"type": "integer"}, "version1": {"type": "integer"}, "version2": {"type": "integer"},
                "maxVersions": {"type": "integer", "default": 20}
            }}),
        ),
        (
            "analyze_dumps",
            "ABAP runtime errors (ST22): list_dumps (id, error type, time, user) or analyze_dump (the full dump text for root-cause analysis; needs dumpId from list_dumps).",
            json!({"type": "object", "properties": {
                "action": {"type": "string", "enum": ["list_dumps", "analyze_dump"]},
                "dumpId": {"type": "string"},
                "maxResults": {"type": "integer", "default": 20, "maximum": 100}
            }, "required": ["action"]}),
        ),
        (
            "get_sap_system_info",
            "SAP system information: clients (T000), release and system type (S/4HANA or ECC from CVERS), system time zone (TTZCU). includeComponents lists all software components.",
            json!({"type": "object", "properties": {"includeComponents": {"type": "boolean", "default": false}}}),
        ),
    ];
    if edit {
        tools.push((
            "replace_string_in_abap_object",
            "Edit ABAP source on the SAP system by replacing one exact text with new text. oldString must occur exactly once in the inactive source: read it first (get_object_source with version inactive) and include 3-5 lines of context. The object is locked, saved as inactive version and unlocked. Check get_object_transport_status first and pass transport only when the user chose or approved it. Afterwards run get_abap_diagnostics and activate_object.",
            json!({"type": "object", "properties": {
                "objectName": object_name, "objectType": object_type, "uri": uri,
                "include": {"type": "string", "enum": ["main", "definitions", "implementations", "macros", "testclasses"], "description": "Classes only: include to edit (default main)."},
                "oldString": {"type": "string", "description": "Exact text to replace (whitespace matters). Empty only when the source is empty."},
                "newString": {"type": "string"},
                "transport": {"type": "string", "description": "Transport request approved by the user, e.g. DEVK900123. Omit for local objects or when the object is already locked in a request."}
            }, "required": ["oldString", "newString"]}),
        ));
    }
    tools
}

/// Runs the tool `name` with `args`; errors become the tool's error text.
pub async fn call(adt: &Adt, name: &str, args: &Map<String, Value>) -> Result<String> {
    match name {
        "search_objects" => search_objects(adt, args).await,
        "get_object_source" => get_object_source(adt, args).await,
        "get_object_by_uri" => get_object_by_uri(adt, args).await,
        "get_object_info" => get_object_info(adt, args).await,
        "search_object_source" => search_object_source(adt, args).await,
        "find_usages" => find_usages(adt, args).await,
        "get_sql_syntax" => Ok(SQL_SYNTAX.to_string()),
        "run_sql_query" => run_sql_query(adt, args).await,
        "get_abap_diagnostics" => get_abap_diagnostics(adt, args).await,
        "activate_object" => activate_object(adt, args).await,
        "run_unit_tests" => run_unit_tests(adt, args).await,
        "run_atc_analysis" => run_atc_analysis(adt, args).await,
        "get_object_transport_status" => get_object_transport_status(adt, args).await,
        "manage_transports" => manage_transports(adt, args).await,
        "get_version_history" => get_version_history(adt, args).await,
        "analyze_dumps" => analyze_dumps(adt, args).await,
        "get_sap_system_info" => get_sap_system_info(adt, args).await,
        "replace_string_in_abap_object" if adt.edit => replace_string(adt, args).await,
        _ => bail!("unknown tool `{name}`"),
    }
}

// --- arguments -----------------------------------------------------------------

fn opt_str<'a>(args: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

fn req_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    opt_str(args, key).ok_or_else(|| anyhow!("missing argument `{key}`"))
}

/// Unmodified string argument (whitespace matters for edits).
fn raw_str<'a>(args: &'a Map<String, Value>, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing argument `{key}`"))
}

/// Integer argument; models sometimes send numbers as strings.
fn opt_num(args: &Map<String, Value>, key: &str) -> Option<u64> {
    match args.get(key)? {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_f64().filter(|n| *n >= 0.0).map(|n| n as u64)),
        Value::String(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn opt_bool(args: &Map<String, Value>, key: &str) -> bool {
    match args.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::String(text)) => text.eq_ignore_ascii_case("true"),
        _ => false,
    }
}

fn version_arg(args: &Map<String, Value>, default: &'static str) -> Result<&'static str> {
    match opt_str(args, "version") {
        None => Ok(default),
        Some(version) if version.eq_ignore_ascii_case("active") => Ok("active"),
        Some(version) if version.eq_ignore_ascii_case("inactive") => Ok("inactive"),
        Some(other) => bail!("version must be `active` or `inactive`, not `{other}`"),
    }
}

// --- objects -------------------------------------------------------------------

/// A repository object as found by the quick search.
#[derive(Debug, Clone, Default, PartialEq)]
struct Object {
    name: String,
    kind: String,
    uri: String,
    package: String,
    description: String,
}

impl Object {
    fn label(&self) -> String {
        if self.kind.is_empty() {
            self.name.clone()
        } else {
            format!("{} ({})", self.name, self.kind)
        }
    }

    fn is_class(&self) -> bool {
        self.kind.starts_with("CLAS") || self.uri.contains("/oo/classes/")
    }

    /// URI of the object's source, or of a class include.
    fn source_uri(&self, include: Option<&str>) -> String {
        match include {
            Some(include) if self.is_class() && include != "main" => {
                format!("{}/includes/{}", self.uri, include.to_ascii_lowercase())
            }
            _ => format!("{}/source/main", self.uri),
        }
    }
}

/// Splits a user-facing type into the `objectType` for the search and the
/// filter for its results: `FUNC` is a function module (`FUGR/FF`), `FUGR`
/// the group itself, `PROG` matches reports and includes.
fn search_type(kind: &str) -> (String, String) {
    let kind = kind.trim().to_ascii_uppercase();
    match kind.as_str() {
        "FUNC" => ("FUGR".into(), "FUGR/FF".into()),
        "FUGR" => ("FUGR".into(), "FUGR/F".into()),
        _ => {
            let main = kind.split('/').next().unwrap_or_default().to_string();
            (main, kind)
        }
    }
}

fn type_matches(kind: &str, filter: &str) -> bool {
    if filter.contains('/') {
        kind.eq_ignore_ascii_case(filter)
    } else {
        kind.split('/')
            .next()
            .is_some_and(|main| main.eq_ignore_ascii_case(filter))
    }
}

fn parse_search_results(body: &str) -> Result<Vec<Object>> {
    let document = xml::parse(body, "search results")?;
    let name_with_description = regex::Regex::new(r"^(\S*)\s*\((.*)\)$").expect("valid regex");
    Ok(xml::descendants(document.root_element(), "objectReference")
        .map(|node| {
            let mut object = Object {
                name: xml::attr_or_empty(node, "name").to_string(),
                kind: xml::attr_or_empty(node, "type").to_string(),
                uri: xml::attr_or_empty(node, "uri").to_string(),
                package: xml::attr_or_empty(node, "packageName").to_string(),
                description: xml::attr_or_empty(node, "description").to_string(),
            };
            // Older systems return names like "ZREPORT (PROGRAM)".
            if let Some(captures) = name_with_description.captures(&object.name.clone()) {
                object.name = captures[1].to_string();
                if object.description.is_empty() {
                    object.description = captures[2].to_string();
                }
            }
            object
        })
        .filter(|object| !object.uri.is_empty())
        .collect())
}

async fn search(adt: &Adt, pattern: &str, kind: Option<&str>, max: u64) -> Result<Vec<Object>> {
    let mut call = Call::get("/sap/bc/adt/repository/informationsystem/search")
        .query("operation", "quickSearch")
        .query("query", pattern)
        .query("maxResults", max.to_string())
        .accept("application/*");
    let filter = kind.map(search_type);
    if let Some((query_type, _)) = &filter {
        call = call.query("objectType", query_type.clone());
    }
    let body = adt
        .client
        .send(call)
        .await
        .context("object search failed")?;
    let mut objects = parse_search_results(&body)?;
    if let Some((_, filter)) = filter {
        objects.retain(|object| type_matches(&object.kind, &filter));
    }
    Ok(objects)
}

/// Rejects patterns that match (almost) every custom object.
fn check_bounded(pattern: &str) -> Result<()> {
    let upper = pattern.trim().to_ascii_uppercase();
    let stem = upper.trim_end_matches('*');
    if upper.contains('*') && matches!(stem, "" | "Z" | "Y") {
        bail!(
            "the pattern `{pattern}` is too broad: the result limit would return an \
             incomplete subset. Use a more specific pattern such as Z*INVOICE* or give types"
        );
    }
    Ok(())
}

fn wildcard_regex(pattern: &str) -> regex::Regex {
    let escaped = regex::escape(pattern.trim())
        .replace(r"\*", ".*")
        .replace(r"\?", ".");
    regex::RegexBuilder::new(&format!("^{escaped}$"))
        .case_insensitive(true)
        .build()
        .unwrap_or_else(|_| regex::Regex::new("^$").expect("valid regex"))
}

/// The object a tool works on: from `uri`, or `objectName` (+ `objectType`)
/// resolved through the search. The second value notes other objects with
/// the same name.
async fn target(adt: &Adt, args: &Map<String, Value>) -> Result<(Object, String)> {
    if let Some(uri) = opt_str(args, "uri") {
        let path = adt_path(uri)?;
        let path = path.split('?').next().unwrap_or(path);
        let object_uri = ["/source/", "/includes/"]
            .iter()
            .find_map(|marker| path.find(marker).map(|index| &path[..index]))
            .unwrap_or(path)
            .trim_end_matches('/');
        let name = object_uri.rsplit('/').next().unwrap_or_default();
        let name = name
            .replace("%2f", "/")
            .replace("%2F", "/")
            .to_ascii_uppercase();
        return Ok((
            Object {
                name,
                uri: object_uri.to_string(),
                ..Object::default()
            },
            String::new(),
        ));
    }
    let name = req_str(args, "objectName").context("give objectName or uri")?;
    resolve(adt, name, opt_str(args, "objectType")).await
}

async fn resolve(adt: &Adt, name: &str, kind: Option<&str>) -> Result<(Object, String)> {
    if name.contains('*') {
        bail!("objectName `{name}` contains a wildcard; use search_objects first");
    }
    let mut found: Vec<Object> = search(adt, name, kind, 50)
        .await?
        .into_iter()
        .filter(|object| object.name.eq_ignore_ascii_case(name))
        .collect();
    if found.is_empty() {
        let kind = kind
            .map(|kind| format!(" of type {kind}"))
            .unwrap_or_default();
        bail!(
            "no object `{name}`{kind} found on the SAP system; check the name with search_objects"
        );
    }
    found.sort_by_key(|object| {
        TYPE_PRIORITY
            .iter()
            .position(|kind| *kind == object.kind)
            .unwrap_or(TYPE_PRIORITY.len())
    });
    let chosen = found.remove(0);
    let others = if found.is_empty() {
        String::new()
    } else {
        format!(
            "\nNote: `{}` also exists as {}; pass objectType to pick another one.",
            chosen.name,
            found
                .iter()
                .map(|object| object.kind.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    Ok((chosen, others))
}

async fn read_source(adt: &Adt, source_uri: &str, version: &str) -> Result<String> {
    let text = adt
        .client
        .send(
            Call::get(source_uri)
                .query("version", version)
                .accept("text/plain"),
        )
        .await?;
    Ok(text)
}

fn normalize_newlines(text: &str) -> String {
    text.replace("\r\n", "\n")
}

/// Lines `start..start+count` (1-based) with a header describing the range.
fn line_range(text: &str, start: Option<u64>, count: Option<u64>) -> (String, String) {
    let lines: Vec<&str> = text.lines().collect();
    let total = lines.len();
    let start = start.unwrap_or(1).max(1) as usize;
    if start > total.max(1) {
        return (
            format!("line {start} is past the end ({total} lines)"),
            String::new(),
        );
    }
    let end = count
        .map(|count| (start - 1 + count as usize).min(total))
        .unwrap_or(total);
    let selected = lines[start - 1..end].join("\n");
    if start == 1 && end == total {
        (format!("{total} lines"), selected)
    } else {
        (format!("lines {start}-{end} of {total}"), selected)
    }
}

/// `METHOD name. ... ENDMETHOD.` from a class source, with its start line.
fn extract_method(source: &str, method: &str) -> Option<(usize, String)> {
    let start = regex::RegexBuilder::new(&format!(r"^\s*METHOD\s+{}\s*\.", regex::escape(method)))
        .case_insensitive(true)
        .build()
        .ok()?;
    let end = regex::RegexBuilder::new(r"^\s*ENDMETHOD\s*\.")
        .case_insensitive(true)
        .build()
        .ok()?;
    let lines: Vec<&str> = source.lines().collect();
    let first = lines.iter().position(|line| start.is_match(line))?;
    let last = lines[first..]
        .iter()
        .position(|line| end.is_match(line))
        .map(|offset| first + offset)
        .unwrap_or(lines.len() - 1);
    Some((first + 1, lines[first..=last].join("\n")))
}

fn looks_like_xml(text: &str) -> bool {
    text.trim_start().starts_with('<')
}

// --- tools ---------------------------------------------------------------------

async fn search_objects(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let pattern = req_str(args, "pattern")?;
    let types: Vec<&str> = args
        .get("types")
        .and_then(Value::as_array)
        .map(|types| types.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    if types.is_empty() {
        check_bounded(pattern)?;
    }
    let max = opt_num(args, "maxResults").unwrap_or(20).clamp(1, 200);
    let mut results: Vec<Object> = Vec::new();
    if types.is_empty() {
        results = search(adt, pattern, None, max).await?;
    } else {
        for kind in types {
            for object in search(adt, pattern, Some(kind), max).await? {
                if !results.iter().any(|known| known.uri == object.uri) {
                    results.push(object);
                }
            }
        }
    }
    results.truncate(max as usize);
    if results.is_empty() {
        return Ok(format!("No objects match `{pattern}`."));
    }
    let mut out = format!("{} object(s) match `{pattern}`:\n", results.len());
    for object in &results {
        let _ = write!(out, "\n{}  {}", object.name, object.kind);
        if !object.package.is_empty() {
            let _ = write!(out, "  package {}", object.package);
        }
        if !object.description.is_empty() {
            let _ = write!(out, "  \"{}\"", object.description);
        }
        let _ = write!(out, "  {}", object.uri);
    }
    if results.len() as u64 == max {
        out.push_str("\n\nThe result limit was reached; narrow the pattern or raise maxResults.");
    }
    Ok(out)
}

async fn get_object_source(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let version = version_arg(args, "active")?;
    let include = opt_str(args, "include");
    let source_uri = match opt_str(args, "uri") {
        Some(uri) if uri.contains("/source/") || uri.contains("/includes/") => {
            adt_path(uri)?.to_string()
        }
        _ => object.source_uri(include),
    };
    let source = match read_source(adt, &source_uri, version).await {
        Ok(source) => normalize_newlines(&source),
        Err(error)
            if matches!(
                status_of(&error),
                Some(StatusCode::NOT_FOUND | StatusCode::NOT_ACCEPTABLE | StatusCode::BAD_REQUEST)
            ) =>
        {
            // Objects without source (data elements, domains, ...): show
            // their XML definition instead.
            let body = adt
                .client
                .send(
                    Call::get(&object.uri)
                        .query("version", version)
                        .accept("application/*"),
                )
                .await
                .with_context(|| {
                    format!("{} has no source and could not be read", object.label())
                })?;
            let document = xml::parse(&body, "object definition")?;
            return Ok(format!(
                "{} has no source code; its definition:\n\n{}{others}",
                object.label(),
                xml::outline(&document)
            ));
        }
        Err(error) => return Err(error),
    };
    if let Some(method) = opt_str(args, "methodName") {
        let Some((line, body)) = extract_method(&source, method) else {
            bail!(
                "method `{method}` not found in {}; list the methods with search_object_source",
                object.label()
            );
        };
        return Ok(format!(
            "{} method {method}, {version} version, from line {line} of {source_uri}:\n\n{body}{others}",
            object.label()
        ));
    }
    let (range, text) = line_range(
        &source,
        opt_num(args, "startLine"),
        opt_num(args, "lineCount"),
    );
    Ok(format!(
        "{} {version} version, {range}, {source_uri}:\n\n{text}{others}",
        object.label()
    ))
}

async fn get_object_by_uri(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let uri = adt_path(req_str(args, "uri")?)?;
    let body = adt
        .client
        .send(Call::get(uri).accept("text/plain, application/*;q=0.9, */*;q=0.8"))
        .await?;
    if looks_like_xml(&body)
        && let Ok(document) = xml::parse(&body, "resource")
    {
        return Ok(format!("{uri}:\n\n{}", xml::outline(&document)));
    }
    let (range, text) = line_range(
        &normalize_newlines(&body),
        opt_num(args, "startLine"),
        opt_num(args, "lineCount"),
    );
    Ok(format!("{uri}, {range}:\n\n{text}"))
}

async fn get_object_info(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let body = adt
        .client
        .send(Call::get(&object.uri).accept("application/*"))
        .await?;
    let document = xml::parse(&body, "object metadata")?;
    let root = document.root_element();
    let mut out = format!("{}\nuri: {}", object.label(), object.uri);
    for (label, key) in [
        ("name", "name"),
        ("type", "type"),
        ("description", "description"),
        ("responsible", "responsible"),
        ("created by", "createdBy"),
        ("created at", "createdAt"),
        ("changed by", "changedBy"),
        ("changed at", "changedAt"),
        ("version", "version"),
        ("language", "masterLanguage"),
    ] {
        if let Some(value) = xml::attr(root, key).filter(|value| !value.is_empty()) {
            let _ = write!(out, "\n{label}: {value}");
        }
    }
    let package = xml::child(root, "packageRef")
        .and_then(|node| xml::attr(node, "name"))
        .map(str::to_string)
        .unwrap_or(object.package.clone());
    if !package.is_empty() {
        let _ = write!(out, "\npackage: {package}");
    }
    let includes: Vec<String> = xml::children(root, "include")
        .filter_map(|node| xml::attr(node, "includeType").map(str::to_string))
        .collect();
    if !includes.is_empty() {
        let _ = write!(out, "\nclass includes: {}", includes.join(", "));
    }
    if let Ok(source) = read_source(adt, &object.source_uri(None), "active").await
        && !looks_like_xml(&source)
    {
        let _ = write!(out, "\nlines (active source): {}", source.lines().count());
    }
    out.push_str(&others);
    Ok(out)
}

async fn search_object_source(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let name = req_str(args, "objectName")?;
    let term = raw_str(args, "searchTerm")?;
    if term.is_empty() {
        bail!("searchTerm is empty");
    }
    let pattern = if opt_bool(args, "isRegexp") {
        term.to_string()
    } else {
        regex::escape(term)
    };
    let matcher = regex::RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .build()
        .with_context(|| format!("invalid regular expression `{term}`"))?;
    let context = opt_num(args, "contextLines").unwrap_or(3).min(10) as usize;
    let version = version_arg(args, "active")?;
    let kind = opt_str(args, "objectType");
    let objects = if name.contains('*') {
        check_bounded(name)?;
        let max = opt_num(args, "maxObjects").unwrap_or(10).clamp(1, 100);
        let mut objects = search(adt, name, kind, max).await?;
        objects
            .retain(|object| TYPE_PRIORITY[..8].contains(&object.kind.as_str()) || kind.is_some());
        objects
    } else {
        vec![resolve(adt, name, kind).await?.0]
    };
    if objects.is_empty() {
        return Ok(format!("No objects with source match `{name}`."));
    }
    const MAX_MATCHES: usize = 500;
    let mut out = String::new();
    let mut total = 0;
    let mut failures = Vec::new();
    for object in &objects {
        let source = match read_source(adt, &object.source_uri(None), version).await {
            Ok(source) => normalize_newlines(&source),
            Err(error) => {
                failures.push(format!("{}: {error:#}", object.label()));
                continue;
            }
        };
        let lines: Vec<&str> = source.lines().collect();
        let hits: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| matcher.is_match(line))
            .map(|(index, _)| index)
            .collect();
        if hits.is_empty() {
            continue;
        }
        total += hits.len();
        let _ = write!(
            out,
            "\n== {} {}: {} match(es)\n",
            object.label(),
            object.uri,
            hits.len()
        );
        let mut last_printed: Option<usize> = None;
        for &hit in hits.iter().take(MAX_MATCHES) {
            let from = hit.saturating_sub(context);
            let to = (hit + context).min(lines.len() - 1);
            if let Some(last) = last_printed
                && from > last + 1
            {
                out.push_str("--\n");
            }
            let from = last_printed.map(|last| from.max(last + 1)).unwrap_or(from);
            for (index, line) in lines.iter().enumerate().take(to + 1).skip(from) {
                let marker = if index == hit { '>' } else { ' ' };
                let _ = writeln!(out, "{marker}{:>5}: {line}", index + 1);
            }
            last_printed = Some(to);
        }
        if total >= MAX_MATCHES {
            out.push_str("\n(match limit reached; narrow the search)\n");
            break;
        }
    }
    let mut result = if total == 0 {
        format!("`{term}` not found in {} object(s).", objects.len())
    } else {
        format!(
            "{total} match(es) of `{term}` in {} object(s) searched:\n{out}",
            objects.len()
        )
    };
    if !failures.is_empty() {
        let _ = write!(result, "\n\nCould not read: {}", failures.join("; "));
    }
    Ok(result)
}

#[derive(Debug, Default, PartialEq)]
struct Usage {
    name: String,
    kind: String,
    description: String,
    package: String,
    uri: String,
    identifier: String,
}

fn parse_usages(body: &str) -> Result<Vec<Usage>> {
    let document = xml::parse(body, "usage references")?;
    let nodes: Vec<_> = xml::descendants(document.root_element(), "referencedObject").collect();
    let has_result_flag = nodes
        .iter()
        .any(|node| xml::attr(*node, "isResult").is_some());
    Ok(nodes
        .into_iter()
        .filter(|node| !has_result_flag || xml::attr(*node, "isResult") == Some("true"))
        .map(|node| {
            let object = xml::child(node, "adtObject");
            let get = |key| {
                object
                    .and_then(|object| xml::attr(object, key))
                    .unwrap_or_default()
            };
            Usage {
                name: get("name").to_string(),
                kind: get("type").to_string(),
                description: get("description").to_string(),
                package: object
                    .and_then(|object| xml::child(object, "packageRef"))
                    .and_then(|package| xml::attr(package, "name"))
                    .unwrap_or_default()
                    .to_string(),
                uri: xml::attr_or_empty(node, "uri").to_string(),
                identifier: xml::child_text(node, "objectIdentifier"),
            }
        })
        .collect())
}

async fn find_usages(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let position =
        opt_num(args, "line").map(|line| (line, opt_num(args, "character").unwrap_or(0)));
    let uri = match position {
        Some((line, column)) => format!(
            "{}#start={line},{column}",
            object.source_uri(opt_str(args, "include"))
        ),
        None => object.uri.clone(),
    };
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<usagereferences:usageReferenceRequest xmlns:usagereferences="http://www.sap.com/adt/ris/usageReferences">
  <usagereferences:affectedObjects/>
</usagereferences:usageReferenceRequest>"#.to_string();
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/repository/informationsystem/usageReferences")
                .query("uri", uri.clone())
                .accept("application/*")
                .body("application/*", body),
        )
        .await
        .context("where-used list failed")?;
    let mut usages = parse_usages(&response)?;
    if let Some(pattern) = opt_str(args, "namePattern") {
        let matcher = wildcard_regex(pattern);
        usages.retain(|usage| matcher.is_match(&usage.name));
    }
    let total = usages.len();
    let start = opt_num(args, "startIndex").unwrap_or(0) as usize;
    let max = opt_num(args, "maxResults").unwrap_or(50).max(1) as usize;
    let page: Vec<Usage> = usages.into_iter().skip(start).take(max).collect();
    let target = match position {
        Some((line, column)) => format!(
            "the symbol at line {line}, column {column} of {}",
            object.label()
        ),
        None => object.label(),
    };
    if page.is_empty() {
        return Ok(format!(
            "No usages of {target} found ({total} in total).{others}"
        ));
    }
    let snippets = if opt_bool(args, "includeSnippets") {
        usage_snippets(adt, &page).await.unwrap_or_else(|error| {
            vec![(
                String::new(),
                vec![format!("(snippets unavailable: {error:#})")],
            )]
        })
    } else {
        Vec::new()
    };
    let mut out = format!(
        "Usages of {target}: {total} in total, showing {}-{}:\n",
        start + 1,
        start + page.len()
    );
    for usage in &page {
        let _ = write!(out, "\n{}  {}", usage.name, usage.kind);
        if !usage.package.is_empty() {
            let _ = write!(out, "  package {}", usage.package);
        }
        if !usage.description.is_empty() {
            let _ = write!(out, "  \"{}\"", usage.description);
        }
        let _ = write!(out, "  {}", usage.uri);
        for (identifier, lines) in &snippets {
            if !identifier.is_empty() && *identifier == usage.identifier {
                for line in lines {
                    let _ = write!(out, "\n    {line}");
                }
            }
        }
    }
    if let Some((_, lines)) = snippets
        .iter()
        .find(|(identifier, _)| identifier.is_empty())
    {
        let _ = write!(out, "\n{}", lines.join("\n"));
    }
    if start + page.len() < total {
        let _ = write!(
            out,
            "\n\nMore usages: call again with startIndex {}.",
            start + page.len()
        );
    }
    out.push_str(&others);
    Ok(out)
}

/// Source lines of each usage, keyed by the usage's object identifier.
async fn usage_snippets(adt: &Adt, usages: &[Usage]) -> Result<Vec<(String, Vec<String>)>> {
    let identifiers: String = usages
        .iter()
        .filter(|usage| !usage.identifier.is_empty())
        .map(|usage| {
            format!(
                r#"<usagereferences:objectIdentifier optional="false">{}</usagereferences:objectIdentifier>"#,
                xml::escape(&usage.identifier)
            )
        })
        .collect();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<usagereferences:usageSnippetRequest xmlns:usagereferences="http://www.sap.com/adt/ris/usageReferences">
  <usagereferences:objectIdentifiers>{identifiers}</usagereferences:objectIdentifiers>
  <usagereferences:affectedObjects/>
</usagereferences:usageSnippetRequest>"#
    );
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/repository/informationsystem/usageSnippets")
                .accept("application/*")
                .body("application/*", body),
        )
        .await?;
    parse_snippets(&response)
}

fn parse_snippets(body: &str) -> Result<Vec<(String, Vec<String>)>> {
    let document = xml::parse(body, "usage snippets")?;
    let start = regex::Regex::new(r"#start=(\d+)").expect("valid regex");
    Ok(
        xml::descendants(document.root_element(), "codeSnippetObject")
            .map(|object| {
                let identifier = xml::child_text(object, "objectIdentifier");
                let lines = xml::descendants(object, "codeSnippet")
                    .map(|snippet| {
                        let line = start
                            .captures(xml::attr_or_empty(snippet, "uri"))
                            .map(|captures| captures[1].to_string())
                            .unwrap_or_else(|| "?".into());
                        format!("line {line}: {}", xml::child_text(snippet, "content"))
                    })
                    .collect();
                (identifier, lines)
            })
            .collect(),
    )
}

/// Result of a data preview query.
#[derive(Debug, Default, PartialEq)]
struct QueryResult {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    total: Option<u64>,
}

fn parse_query_result(body: &str) -> Result<QueryResult> {
    let document = xml::parse(body, "query result")?;
    let root = document.root_element();
    let total = xml::descendants(root, "totalRows")
        .next()
        .and_then(|node| xml::text(node).parse().ok());
    let mut columns = Vec::new();
    let mut values: Vec<Vec<String>> = Vec::new();
    for column in xml::descendants(root, "columns") {
        let name = xml::child(column, "metadata")
            .and_then(|metadata| xml::attr(metadata, "name"))
            .unwrap_or_default();
        columns.push(name.to_string());
        values.push(
            xml::descendants(column, "data")
                .map(|data| data.text().unwrap_or_default().to_string())
                .collect(),
        );
    }
    let count = values.iter().map(Vec::len).max().unwrap_or(0);
    let rows = (0..count)
        .map(|row| {
            values
                .iter()
                .map(|column| column.get(row).cloned().unwrap_or_default())
                .collect()
        })
        .collect();
    Ok(QueryResult {
        columns,
        rows,
        total,
    })
}

fn markdown_table(result: &QueryResult) -> String {
    let cell = |text: &str| text.replace('|', "\\|").replace('\n', " ");
    let mut out = format!(
        "| {} |\n|{}|",
        result
            .columns
            .iter()
            .map(|c| cell(c))
            .collect::<Vec<_>>()
            .join(" | "),
        result
            .columns
            .iter()
            .map(|_| "---")
            .collect::<Vec<_>>()
            .join("|")
    );
    for row in &result.rows {
        let _ = write!(
            out,
            "\n| {} |",
            row.iter().map(|c| cell(c)).collect::<Vec<_>>().join(" | ")
        );
    }
    out
}

async fn query(adt: &Adt, sql: &str, max_rows: u64) -> Result<QueryResult> {
    let body = adt
        .client
        .send(
            Call::post("/sap/bc/adt/datapreview/freestyle")
                .query("rowNumber", max_rows.to_string())
                .accept("application/*")
                .body("text/plain", sql),
        )
        .await?;
    parse_query_result(&body)
}

async fn run_sql_query(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let sql = req_str(args, "sql")?;
    if !sql.trim_start().to_ascii_uppercase().starts_with("SELECT")
        && !sql.trim_start().to_ascii_uppercase().starts_with("WITH")
    {
        bail!("only SELECT statements can be run");
    }
    let max = opt_num(args, "maxRows").unwrap_or(100).clamp(1, 5000);
    let result = query(adt, sql, max)
        .await
        .context("query failed (see get_sql_syntax for ABAP SQL differences)")?;
    let mut out = match result.total {
        Some(total) if total > result.rows.len() as u64 => format!(
            "{} of {total} rows (raise maxRows or narrow the WHERE clause for more):\n\n",
            result.rows.len()
        ),
        _ => format!("{} rows:\n\n", result.rows.len()),
    };
    out.push_str(&markdown_table(&result));
    Ok(out)
}

#[derive(Debug, PartialEq)]
struct CheckMessage {
    severity: String,
    line: Option<u64>,
    column: Option<u64>,
    text: String,
    uri: String,
}

fn parse_check_messages(body: &str) -> Result<Vec<CheckMessage>> {
    let document = xml::parse(body, "syntax check result")?;
    let position = regex::Regex::new(r"^([^#]*)#start=(\d+),(\d+)").expect("valid regex");
    Ok(xml::descendants(document.root_element(), "checkMessage")
        .map(|message| {
            let raw = xml::attr_or_empty(message, "uri");
            let (uri, line, column) = match position.captures(raw) {
                Some(captures) => (
                    captures[1].to_string(),
                    captures[2].parse().ok(),
                    captures[3].parse().ok(),
                ),
                None => (raw.to_string(), None, None),
            };
            CheckMessage {
                severity: xml::attr_or_empty(message, "type").to_string(),
                line,
                column,
                text: xml::attr_or_empty(message, "shortText").to_string(),
                uri,
            }
        })
        .collect())
}

async fn get_abap_diagnostics(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let version = version_arg(args, "inactive")?;
    let source_uri = object.source_uri(opt_str(args, "include"));
    let source = read_source(adt, &source_uri, version).await?;
    let content = base64::engine::general_purpose::STANDARD.encode(source.as_bytes());
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<chkrun:checkObjectList xmlns:chkrun="http://www.sap.com/adt/checkrun" xmlns:adtcore="http://www.sap.com/adt/core">
  <chkrun:checkObject adtcore:uri="{object_uri}" chkrun:version="{version}">
    <chkrun:artifacts>
      <chkrun:artifact chkrun:contentType="text/plain; charset=utf-8" chkrun:uri="{source}">
        <chkrun:content>{content}</chkrun:content>
      </chkrun:artifact>
    </chkrun:artifacts>
  </chkrun:checkObject>
</chkrun:checkObjectList>"#,
        object_uri = xml::escape(&object.uri),
        source = xml::escape(&source_uri),
    );
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/checkruns")
                .query("reporters", "abapCheckRun")
                .accept("application/*")
                .body("application/*", body),
        )
        .await
        .context("syntax check failed")?;
    let messages = parse_check_messages(&response)?;
    if messages.is_empty() {
        return Ok(format!(
            "{} ({version}): no syntax errors or warnings.{others}",
            object.label()
        ));
    }
    let errors = messages
        .iter()
        .filter(|message| matches!(message.severity.as_str(), "E" | "A" | "X"))
        .count();
    let mut out = format!(
        "{} ({version}): {errors} error(s), {} other message(s):\n",
        object.label(),
        messages.len() - errors
    );
    for message in &messages {
        let position = match (message.line, message.column) {
            (Some(line), Some(column)) => format!("line {line}, col {column}"),
            _ => "?".to_string(),
        };
        let _ = write!(out, "\n[{}] {position}: {}", message.severity, message.text);
        if !message.uri.is_empty() && message.uri != source_uri {
            let _ = write!(out, " ({})", message.uri);
        }
    }
    out.push_str(&others);
    Ok(out)
}

fn parse_activation(body: &str) -> Result<(bool, Vec<String>, Vec<String>)> {
    if body.trim().is_empty() {
        return Ok((true, Vec::new(), Vec::new()));
    }
    let document = xml::parse(body, "activation result")?;
    let root = document.root_element();
    let mut messages = Vec::new();
    let mut failed = false;
    for message in xml::descendants(root, "msg") {
        let kind = xml::attr_or_empty(message, "type");
        if matches!(kind, "E" | "A" | "X") {
            failed = true;
        }
        let text = xml::descendants(message, "txt")
            .map(xml::text)
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let text = if text.is_empty() {
            xml::attr(message, "shortText")
                .unwrap_or("Syntax error")
                .to_string()
        } else {
            text
        };
        let mut line = format!("[{kind}] ");
        if let Some(object) = xml::attr(message, "objDescr").filter(|text| !text.is_empty()) {
            line.push_str(&format!("{object}: "));
        }
        if let Some(number) = xml::attr(message, "line").filter(|line| *line != "0") {
            line.push_str(&format!("line {number}: "));
        }
        line.push_str(&text);
        messages.push(line);
    }
    let inactive = parse_inactive(&document);
    Ok((!failed && inactive.is_empty(), messages, inactive))
}

/// Inactive objects of an `ioc:inactiveObjects` or `adtcore:objectReferences`
/// document, as `NAME (TYPE) uri [transport]` lines.
fn parse_inactive(document: &roxmltree::Document<'_>) -> Vec<String> {
    let root = document.root_element();
    let describe = |reference: roxmltree::Node<'_, '_>| {
        format!(
            "{} ({}) {}",
            xml::attr_or_empty(reference, "name"),
            xml::attr_or_empty(reference, "type"),
            xml::attr_or_empty(reference, "uri")
        )
    };
    if root.tag_name().name() == "objectReferences" {
        return xml::children(root, "objectReference")
            .map(describe)
            .collect();
    }
    xml::descendants(root, "entry")
        .filter_map(|entry| {
            let object =
                xml::child(entry, "object").and_then(|object| xml::child(object, "ref"))?;
            if xml::attr(object, "uri").is_none_or(str::is_empty) {
                return None;
            }
            let transport = xml::child(entry, "transport")
                .and_then(|transport| xml::child(transport, "ref"))
                .and_then(|reference| xml::attr(reference, "name"))
                .filter(|name| !name.is_empty())
                .map(|name| format!(" [transport {name}]"))
                .unwrap_or_default();
            Some(format!("{}{transport}", describe(object)))
        })
        .collect()
}

async fn activate_object(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    if opt_str(args, "action") == Some("list_inactive") {
        let body =
            adt.client
                .send(Call::get("/sap/bc/adt/activation/inactiveobjects").accept(
                    "application/vnd.sap.adt.inactivectsobjects.v1+xml, application/xml;q=0.8",
                ))
                .await?;
        let document = xml::parse(&body, "inactive objects")?;
        let inactive = parse_inactive(&document);
        return Ok(if inactive.is_empty() {
            "No inactive objects.".to_string()
        } else {
            format!(
                "{} inactive object(s):\n{}",
                inactive.len(),
                inactive.join("\n")
            )
        });
    }
    let mut requests: Vec<Map<String, Value>> = args
        .get("objects")
        .and_then(Value::as_array)
        .map(|objects| {
            objects
                .iter()
                .filter_map(|o| o.as_object().cloned())
                .collect()
        })
        .unwrap_or_default();
    if requests.is_empty() {
        requests.push(args.clone());
    }
    let mut objects = Vec::new();
    for request in &requests {
        objects.push(target(adt, request).await?.0);
    }
    let references: String = objects
        .iter()
        .map(|object| {
            format!(
                r#"<adtcore:objectReference adtcore:uri="{}" adtcore:name="{}"/>"#,
                xml::escape(&object.uri),
                xml::escape(&object.name)
            )
        })
        .collect();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">{references}</adtcore:objectReferences>"#
    );
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/activation")
                .query("method", "activate")
                .query("preauditRequested", "true")
                .accept("application/xml")
                .body("application/xml", body),
        )
        .await
        .context("activation failed")?;
    let (success, messages, inactive) = parse_activation(&response)?;
    let names = objects
        .iter()
        .map(Object::label)
        .collect::<Vec<_>>()
        .join(", ");
    let mut out = if success {
        format!("Activated {names}.")
    } else {
        format!("Activation of {names} failed.")
    };
    if !messages.is_empty() {
        let _ = write!(out, "\n\nMessages:\n{}", messages.join("\n"));
    }
    if !inactive.is_empty() {
        let _ = write!(
            out,
            "\n\nStill inactive (activate them together if they belong to the change):\n{}",
            inactive.join("\n")
        );
    }
    Ok(out)
}

#[derive(Debug, Default, PartialEq)]
struct TestMethod {
    class: String,
    name: String,
    seconds: String,
    alerts: Vec<String>,
}

fn parse_alerts(node: roxmltree::Node<'_, '_>) -> Vec<String> {
    xml::children(node, "alerts")
        .flat_map(|alerts| xml::children(alerts, "alert"))
        .map(|alert| {
            let mut text = format!(
                "{} ({}): {}",
                xml::attr_or_empty(alert, "kind"),
                xml::attr_or_empty(alert, "severity"),
                xml::child_text(alert, "title")
            );
            for detail in xml::descendants(alert, "detail") {
                if let Some(detail) = xml::attr(detail, "text").filter(|t| !t.is_empty()) {
                    let _ = write!(text, "\n      {detail}");
                }
            }
            for entry in xml::descendants(alert, "stackEntry") {
                let _ = write!(
                    text,
                    "\n      at {} {}",
                    xml::attr_or_empty(entry, "description"),
                    xml::attr_or_empty(entry, "uri")
                );
            }
            text
        })
        .collect()
}

fn parse_unit_results(body: &str) -> Result<(Vec<TestMethod>, Vec<String>)> {
    let document = xml::parse(body, "unit test result")?;
    let mut methods = Vec::new();
    let mut class_alerts = Vec::new();
    for class in xml::descendants(document.root_element(), "testClass") {
        let class_name = xml::attr_or_empty(class, "name").to_string();
        for alert in parse_alerts(class) {
            class_alerts.push(format!("{class_name}: {alert}"));
        }
        for method in xml::descendants(class, "testMethod") {
            methods.push(TestMethod {
                class: class_name.clone(),
                name: xml::attr_or_empty(method, "name").to_string(),
                seconds: xml::attr_or_empty(method, "executionTime").to_string(),
                alerts: parse_alerts(method),
            });
        }
    }
    // Alerts of the program itself, e.g. syntax errors in the test classes.
    for program in xml::descendants(document.root_element(), "program") {
        for alert in parse_alerts(program) {
            class_alerts.push(format!("{}: {alert}", xml::attr_or_empty(program, "name")));
        }
    }
    Ok((methods, class_alerts))
}

async fn run_unit_tests(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let dangerous = opt_bool(args, "includeDangerous");
    let long = opt_bool(args, "includeLong");
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<aunit:runConfiguration xmlns:aunit="http://www.sap.com/adt/aunit">
  <external><coverage active="false"/></external>
  <options>
    <uriType value="semantic"/>
    <testDeterminationStrategy sameProgram="true" assignedTests="false"/>
    <testRiskLevels harmless="true" dangerous="{dangerous}" critical="{dangerous}"/>
    <testDurations short="true" medium="true" long="{long}"/>
    <withNavigationUri enabled="true"/>
  </options>
  <adtcore:objectSets xmlns:adtcore="http://www.sap.com/adt/core">
    <objectSet kind="inclusive">
      <adtcore:objectReferences>
        <adtcore:objectReference adtcore:uri="{uri}"/>
      </adtcore:objectReferences>
    </objectSet>
  </adtcore:objectSets>
</aunit:runConfiguration>"#,
        uri = xml::escape(&object.uri)
    );
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/abapunit/testruns")
                .accept("application/*")
                .body("application/*", body),
        )
        .await
        .context("unit test run failed")?;
    let (methods, general) = parse_unit_results(&response)?;
    if methods.is_empty() && general.is_empty() {
        return Ok(format!(
            "No unit tests found for {} (or none matched the risk level and duration).{others}",
            object.label()
        ));
    }
    let failed: Vec<&TestMethod> = methods.iter().filter(|m| !m.alerts.is_empty()).collect();
    let mut out = format!(
        "{}: {} test method(s), {} passed, {} failed.",
        object.label(),
        methods.len(),
        methods.len() - failed.len(),
        failed.len()
    );
    for alert in &general {
        let _ = write!(out, "\n\n{alert}");
    }
    for method in &failed {
        let _ = write!(out, "\n\nFAILED {}->{}", method.class, method.name);
        for alert in &method.alerts {
            let _ = write!(out, "\n  {alert}");
        }
    }
    let passed: Vec<String> = methods
        .iter()
        .filter(|m| m.alerts.is_empty())
        .map(|m| format!("{}->{} ({}s)", m.class, m.name, m.seconds))
        .collect();
    if !passed.is_empty() {
        let _ = write!(out, "\n\nPassed:\n{}", passed.join("\n"));
    }
    out.push_str(&others);
    Ok(out)
}

/// Seconds since the Unix epoch of an ISO 8601 UTC timestamp such as
/// `2024-03-01T10:20:30Z` (fractions and offsets are ignored).
fn iso_seconds(timestamp: &str) -> Option<i64> {
    let re = regex::Regex::new(r"^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2}):(\d{2})").ok()?;
    let c = re.captures(timestamp.trim())?;
    let n = |i: usize| c[i].parse::<i64>().ok();
    let (year, month, day) = (n(1)?, n(2)?, n(3)?);
    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + n(4)? * 3600 + n(5)? * 60 + n(6)?)
}

#[derive(Debug, PartialEq)]
struct Finding {
    priority: u64,
    object: String,
    line: Option<String>,
    check: String,
    message: String,
}

fn parse_worklist(body: &str) -> Result<Vec<Finding>> {
    let document = xml::parse(body, "ATC worklist")?;
    let position = regex::Regex::new(r"#start=(\d+)").expect("valid regex");
    let mut findings = Vec::new();
    for object in xml::descendants(document.root_element(), "object") {
        let name = format!(
            "{} ({})",
            xml::attr_or_empty(object, "name"),
            xml::attr_or_empty(object, "type")
        );
        for finding in xml::descendants(object, "finding") {
            findings.push(Finding {
                priority: xml::attr_or_empty(finding, "priority").parse().unwrap_or(9),
                object: name.clone(),
                line: position
                    .captures(xml::attr_or_empty(finding, "location"))
                    .map(|captures| captures[1].to_string()),
                check: xml::attr_or_empty(finding, "checkTitle").to_string(),
                message: xml::attr_or_empty(finding, "messageTitle").to_string(),
            });
        }
    }
    findings.sort_by_key(|finding| finding.priority);
    Ok(findings)
}

async fn run_atc_analysis(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let variant = match opt_str(args, "variant") {
        Some(variant) => variant.to_string(),
        None => {
            let body = adt
                .client
                .send(
                    Call::get("/sap/bc/adt/atc/customizing")
                        .accept("application/xml, application/vnd.sap.atc.customizing-v1+xml"),
                )
                .await
                .context("could not read the ATC customizing")?;
            let document = xml::parse(&body, "ATC customizing")?;
            xml::descendants(document.root_element(), "property")
                .find(|property| xml::attr(*property, "name") == Some("systemCheckVariant"))
                .and_then(|property| xml::attr(property, "value"))
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .ok_or_else(|| anyhow!("the system has no default ATC variant; pass variant"))?
        }
    };
    let worklist = adt
        .client
        .send(
            Call::post("/sap/bc/adt/atc/worklists")
                .query("checkVariant", variant.clone())
                .accept("text/plain"),
        )
        .await
        .with_context(|| format!("could not create an ATC worklist for variant {variant}"))?;
    let worklist = worklist.trim().to_string();
    let max = opt_num(args, "maxFindings").unwrap_or(100).max(1);
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<atc:run maximumVerdicts="{max}" xmlns:atc="http://www.sap.com/adt/atc">
  <objectSets xmlns:adtcore="http://www.sap.com/adt/core">
    <objectSet kind="inclusive">
      <adtcore:objectReferences>
        <adtcore:objectReference adtcore:uri="{uri}"/>
      </adtcore:objectReferences>
    </objectSet>
  </objectSets>
</atc:run>"#,
        uri = xml::escape(&object.uri)
    );
    let run = adt
        .client
        .send(
            Call::post("/sap/bc/adt/atc/runs")
                .query("worklistId", worklist.clone())
                .accept("application/xml")
                .body("application/xml", body),
        )
        .await
        .context("ATC run failed")?;
    let run_document = xml::parse(&run, "ATC run")?;
    let run_root = run_document.root_element();
    let run_id = xml::descendants(run_root, "worklistId")
        .next()
        .map(xml::text)
        .filter(|id| !id.is_empty())
        .unwrap_or(worklist);
    let timestamp = xml::descendants(run_root, "worklistTimestamp")
        .next()
        .and_then(|node| iso_seconds(&xml::text(node)));
    let infos: Vec<String> = xml::descendants(run_root, "info")
        .map(|info| xml::child_text(info, "description"))
        .filter(|text| !text.is_empty())
        .collect();
    let path = format!("/sap/bc/adt/atc/worklists/{run_id}");
    let mut call = Call::get(&path)
        .query("usedObjectSet", ATC_LAST_RUN)
        .query("includeExemptedFindings", "false")
        .accept("application/atc.worklist.v1+xml");
    if let Some(timestamp) = timestamp {
        call = call.query("timestamp", timestamp.to_string());
    }
    let worklist = adt
        .client
        .send(call)
        .await
        .context("could not read the ATC results")?;
    let findings = parse_worklist(&worklist)?;
    let mut out = if findings.is_empty() {
        format!("ATC ({variant}) found nothing in {}.", object.label())
    } else {
        let count = |p: u64| findings.iter().filter(|f| f.priority == p).count();
        format!(
            "ATC ({variant}) on {}: {} finding(s): {} priority 1, {} priority 2, {} priority 3.\n",
            object.label(),
            findings.len(),
            count(1),
            count(2),
            count(3)
        )
    };
    for finding in &findings {
        let line = finding
            .line
            .as_ref()
            .map(|line| format!(" line {line}"))
            .unwrap_or_default();
        let _ = write!(
            out,
            "\nP{} {}{line}: {} - {}",
            finding.priority, finding.object, finding.check, finding.message
        );
    }
    if !infos.is_empty() {
        let _ = write!(out, "\n\nATC info: {}", infos.join("; "));
    }
    out.push_str(&others);
    Ok(out)
}

async fn get_object_transport_status(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let package = opt_str(args, "packageName").unwrap_or_default();
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0"><asx:values><DATA><DEVCLASS>{}</DEVCLASS><OPERATION>I</OPERATION><URI>{}</URI></DATA></asx:values></asx:abap>"#,
        xml::escape(package),
        xml::escape(&object.uri)
    );
    let content_type = "application/vnd.sap.as+xml; charset=UTF-8; dataname=com.sap.adt.transport.service.checkData";
    let response = adt
        .client
        .send(
            Call::post("/sap/bc/adt/cts/transportchecks")
                .accept("application/vnd.sap.as+xml;charset=UTF-8;dataname=com.sap.adt.transport.service.checkData")
                .body(content_type, body),
        )
        .await
        .context("transport check failed")?;
    Ok(format!(
        "{}{others}",
        describe_transport_check(&object, &response)?
    ))
}

fn describe_transport_check(object: &Object, body: &str) -> Result<String> {
    let document = xml::parse(body, "transport check")?;
    let root = document.root_element();
    let Some(data) = xml::descendants(root, "DATA").next() else {
        return Ok(xml::outline(&document));
    };
    let field = |name: &'static str| xml::child_text(data, name);
    let locked_in = xml::child(data, "LOCKS")
        .and_then(|locks| xml::descendants(locks, "TRKORR").next())
        .map(xml::text)
        .filter(|text| !text.is_empty());
    let package = field("DEVCLASS");
    let status = if let Some(request) = &locked_in {
        format!("locked in transport request {request}")
    } else if package.eq_ignore_ascii_case("$TMP") || field("RECORDING") != "X" {
        "local object, no transport request needed".to_string()
    } else {
        "not locked; a transport request is needed for changes".to_string()
    };
    let mut out = format!("{}: {status}.", object.label());
    if !package.is_empty() {
        let _ = write!(out, "\npackage: {package}");
    }
    let proposals: Vec<String> = xml::child(data, "REQUESTS")
        .map(|requests| {
            xml::descendants(requests, "REQ_HEADER")
                .map(|header| {
                    format!(
                        "{} {} ({})",
                        xml::child_text(header, "TRKORR"),
                        xml::child_text(header, "AS4TEXT"),
                        xml::child_text(header, "AS4USER")
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    if !proposals.is_empty() {
        let _ = write!(out, "\nOpen requests SAP offers:\n{}", proposals.join("\n"));
    }
    let messages: Vec<String> = xml::descendants(data, "CTS_MESSAGE")
        .map(|message| {
            format!(
                "[{}] {}",
                xml::child_text(message, "SEVERITY"),
                xml::child_text(message, "TEXT")
            )
        })
        .collect();
    if !messages.is_empty() {
        let _ = write!(out, "\nMessages:\n{}", messages.join("\n"));
    }
    Ok(out)
}

/// One `tm:request` with its tasks and objects.
fn describe_request(request: roxmltree::Node<'_, '_>, with_objects: bool) -> String {
    let mut out = format!(
        "{} [{}] {} - {}",
        xml::attr_or_empty(request, "number"),
        xml::attr(request, "status_text")
            .filter(|text| !text.is_empty())
            .unwrap_or_else(|| xml::attr_or_empty(request, "status")),
        xml::attr_or_empty(request, "owner"),
        xml::attr_or_empty(request, "desc")
    );
    let tasks: Vec<_> = xml::children(request, "task").collect();
    for task in &tasks {
        let _ = write!(
            out,
            "\n  task {} {} - {}",
            xml::attr_or_empty(*task, "number"),
            xml::attr_or_empty(*task, "owner"),
            xml::attr_or_empty(*task, "desc")
        );
    }
    let mut objects: Vec<String> = Vec::new();
    for object in xml::descendants(request, "abap_object") {
        let line = format!(
            "{} {} {}",
            xml::attr_or_empty(object, "pgmid"),
            xml::attr_or_empty(object, "type"),
            xml::attr_or_empty(object, "name")
        );
        if !objects.contains(&line) {
            objects.push(line);
        }
    }
    if with_objects {
        for object in &objects {
            let _ = write!(out, "\n  object {object}");
        }
    } else if !objects.is_empty() {
        let _ = write!(out, " ({} objects)", objects.len());
    }
    out
}

fn describe_user_transports(body: &str) -> Result<String> {
    let document = xml::parse(body, "transport requests")?;
    let mut out = Vec::new();
    for request in xml::descendants(document.root_element(), "request") {
        let state = request
            .parent_element()
            .map(|parent| parent.tag_name().name())
            .unwrap_or_default();
        let target = request
            .ancestors()
            .find(|node| node.tag_name().name() == "target")
            .and_then(|node| xml::attr(node, "name"))
            .unwrap_or_default();
        let category = request
            .ancestors()
            .find(|node| matches!(node.tag_name().name(), "workbench" | "customizing"))
            .map(|node| node.tag_name().name())
            .unwrap_or_default();
        out.push(format!(
            "{} ({category}, {state}, target {target})",
            describe_request(request, false)
        ));
    }
    Ok(if out.is_empty() {
        "No transport requests.".to_string()
    } else {
        format!("{} request(s):\n\n{}", out.len(), out.join("\n"))
    })
}

async fn manage_transports(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let hint = "older systems lack this ADT API; query E070/E071 with run_sql_query instead";
    match req_str(args, "action")? {
        "get_user_transports" => {
            let user = opt_str(args, "user")
                .unwrap_or(adt.client.user())
                .to_ascii_uppercase();
            let body = adt
                .client
                .send(
                    Call::get("/sap/bc/adt/cts/transportrequests")
                        .query("user", user.clone())
                        .query("targets", "true"),
                )
                .await
                .with_context(|| format!("could not read the requests of {user} ({hint})"))?;
            Ok(format!(
                "Transport requests of {user}: {}",
                describe_user_transports(&body)?
            ))
        }
        "get_transport_details" | "get_transport_objects" => {
            let number = req_str(args, "transportNumber")?.to_ascii_uppercase();
            if !number.chars().all(|c| c.is_ascii_alphanumeric()) {
                bail!("invalid transport number `{number}`");
            }
            let path = format!("/sap/bc/adt/cts/transportrequests/{number}");
            let body = adt
                .client
                .send(Call::get(&path).accept("application/vnd.sap.adt.transportorganizer.v1+xml"))
                .await
                .with_context(|| format!("could not read {number} ({hint})"))?;
            let document = xml::parse(&body, "transport request")?;
            Ok(
                match xml::descendants(document.root_element(), "request").next() {
                    Some(request) => describe_request(request, true),
                    None => xml::outline(&document),
                },
            )
        }
        other => bail!("unknown action `{other}`"),
    }
}

#[derive(Debug, PartialEq)]
struct Revision {
    uri: String,
    title: String,
    date: String,
    author: String,
    transport: String,
}

/// Resolves a relative `href` of an object structure like the TypeScript
/// client's `followUrl`.
fn follow_url(base: &str, href: &str) -> String {
    if href.starts_with("/sap/") {
        return href.to_string();
    }
    if let Some(relative) = href.strip_prefix("./") {
        let directory = base.rsplit_once('/').map(|(dir, _)| dir).unwrap_or(base);
        return format!("{directory}/{relative}");
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        href.trim_start_matches('/')
    )
}

fn versions_link(body: &str, object_uri: &str, include: &str) -> Result<Option<String>> {
    const VERSIONS: &str = "http://www.sap.com/adt/relations/versions";
    let document = xml::parse(body, "object structure")?;
    let root = document.root_element();
    let owner = xml::children(root, "include")
        .find(|node| xml::attr(*node, "includeType") == Some(include))
        .unwrap_or(root);
    Ok(xml::children(owner, "link")
        .find(|link| xml::attr(*link, "rel") == Some(VERSIONS))
        .and_then(|link| xml::attr(link, "href"))
        .map(|href| follow_url(object_uri, href)))
}

fn parse_revisions(body: &str) -> Result<Vec<Revision>> {
    const TRANSPORT_TYPE: &str = "application/vnd.sap.adt.transportrequests.v1+xml";
    let document = xml::parse(body, "version history")?;
    Ok(xml::descendants(document.root_element(), "entry")
        .map(|entry| {
            let links: Vec<_> = xml::children(entry, "link").collect();
            let transport = links
                .iter()
                .find(|link| xml::attr(**link, "type") == Some(TRANSPORT_TYPE))
                .or(links.first())
                .and_then(|link| xml::attr(*link, "name"))
                .unwrap_or_default();
            Revision {
                uri: xml::child(entry, "content")
                    .and_then(|content| xml::attr(content, "src"))
                    .unwrap_or_default()
                    .to_string(),
                title: xml::child_text(entry, "title"),
                date: xml::child_text(entry, "updated"),
                author: xml::child(entry, "author")
                    .map(|author| xml::child_text(author, "name"))
                    .unwrap_or_default(),
                transport: transport.to_string(),
            }
        })
        .collect())
}

async fn get_version_history(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let (object, others) = target(adt, args).await?;
    let include = opt_str(args, "include").unwrap_or("main");
    let structure = adt
        .client
        .send(Call::get(&object.uri).accept("application/*"))
        .await?;
    let feed_uri = versions_link(&structure, &object.uri, include)?
        .unwrap_or_else(|| format!("{}/versions", object.source_uri(Some(include))));
    let feed = adt
        .client
        .send(Call::get(&feed_uri).accept("application/atom+xml;type=feed"))
        .await
        .context("could not read the version history")?;
    let revisions = parse_revisions(&feed)?;
    if revisions.is_empty() {
        return Ok(format!("{} has no versions.{others}", object.label()));
    }
    let pick = |key: &str| -> Result<&Revision> {
        let number = opt_num(args, key).ok_or_else(|| anyhow!("missing argument `{key}`"))?;
        revisions
            .get((number as usize).wrapping_sub(1))
            .ok_or_else(|| {
                anyhow!(
                    "{key} {number} does not exist ({} versions)",
                    revisions.len()
                )
            })
    };
    match opt_str(args, "action").unwrap_or("list_versions") {
        "list_versions" => {
            let max = opt_num(args, "maxVersions").unwrap_or(20).max(1) as usize;
            let mut out = format!(
                "{}: {} version(s), 1 = most recent:\n",
                object.label(),
                revisions.len()
            );
            for (index, revision) in revisions.iter().take(max).enumerate() {
                let _ = write!(
                    out,
                    "\n{}. {} {} {}",
                    index + 1,
                    revision.date,
                    revision.author,
                    revision.title
                );
                if !revision.transport.is_empty() {
                    let _ = write!(out, " [transport {}]", revision.transport);
                }
            }
            out.push_str(&others);
            Ok(out)
        }
        "get_version_source" => {
            let revision = pick("versionNumber")?;
            let source = adt
                .client
                .send(Call::get(&revision.uri).accept("text/plain"))
                .await?;
            Ok(format!(
                "{} version from {} by {}:\n\n{}",
                object.label(),
                revision.date,
                revision.author,
                normalize_newlines(&source)
            ))
        }
        "compare_versions" => {
            let (first, second) = (pick("version1")?, pick("version2")?);
            let old = adt
                .client
                .send(Call::get(&second.uri).accept("text/plain"))
                .await?;
            let new = adt
                .client
                .send(Call::get(&first.uri).accept("text/plain"))
                .await?;
            let (old, new) = (normalize_newlines(&old), normalize_newlines(&new));
            let diff = similar::TextDiff::from_lines(&old, &new)
                .unified_diff()
                .context_radius(3)
                .header(
                    &format!("{} ({})", second.date, second.author),
                    &format!("{} ({})", first.date, first.author),
                )
                .to_string();
            Ok(if diff.is_empty() {
                "The versions are identical.".to_string()
            } else {
                diff
            })
        }
        other => bail!("unknown action `{other}`"),
    }
}

#[derive(Debug, PartialEq)]
struct Dump {
    id: String,
    error: String,
    date: String,
    author: String,
    title: String,
    summary: String,
}

fn parse_dumps(body: &str) -> Result<Vec<Dump>> {
    let document = xml::parse(body, "dumps feed")?;
    Ok(xml::descendants(document.root_element(), "entry")
        .map(|entry| {
            let categories: Vec<_> = xml::children(entry, "category").collect();
            let error = categories
                .iter()
                .find(|category| xml::attr(**category, "label") == Some("ABAP runtime error"))
                .or(categories.first())
                .and_then(|category| xml::attr(*category, "term"))
                .unwrap_or_default();
            Dump {
                id: xml::child_text(entry, "id"),
                error: error.to_string(),
                date: xml::child_text(entry, "updated"),
                author: xml::child(entry, "author")
                    .map(|author| xml::child_text(author, "name"))
                    .unwrap_or_default(),
                title: xml::child_text(entry, "title"),
                summary: xml::child_text(entry, "summary"),
            }
        })
        .collect())
}

async fn analyze_dumps(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let body = adt
        .client
        .send(Call::get("/sap/bc/adt/runtime/dumps").accept("application/atom+xml;type=feed"))
        .await
        .context("could not read the runtime errors (ST22)")?;
    let dumps = parse_dumps(&body)?;
    match req_str(args, "action")? {
        "list_dumps" => {
            if dumps.is_empty() {
                return Ok("No runtime errors (dumps) found.".to_string());
            }
            let max = opt_num(args, "maxResults").unwrap_or(20).clamp(1, 100) as usize;
            let mut out = format!(
                "{} of {} runtime error(s), newest first; pass the dump ID to analyze_dump:\n",
                dumps.len().min(max),
                dumps.len()
            );
            for (index, dump) in dumps.iter().take(max).enumerate() {
                let _ = write!(
                    out,
                    "\n{}. {} at {} by {}\n   {}\n   Dump ID: {}",
                    index + 1,
                    dump.error,
                    dump.date,
                    dump.author,
                    dump.title,
                    dump.id
                );
            }
            Ok(out)
        }
        "analyze_dump" => {
            let id = req_str(args, "dumpId")?;
            let dump = dumps
                .iter()
                .find(|dump| dump.id == id)
                .or_else(|| dumps.iter().find(|dump| dump.id.ends_with(id)))
                .ok_or_else(|| anyhow!("no dump with ID `{id}`; list them with list_dumps"))?;
            Ok(format!(
                "Runtime error {}\nTime: {}\nUser: {}\nTitle: {}\nDump ID: {}\n\n{}",
                dump.error,
                dump.date,
                dump.author,
                dump.title,
                dump.id,
                xml::html_to_text(&dump.summary)
            ))
        }
        other => bail!("unknown action `{other}`"),
    }
}

async fn get_sap_system_info(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let mut out = format!(
        "SAP ADT system, logon user {}, client {}",
        adt.client.user(),
        adt.client.sap_client().unwrap_or("(default)")
    );
    match query(
        adt,
        "SELECT mandt, mtext, ort01, mwaer, cccategory FROM t000",
        100,
    )
    .await
    {
        Ok(clients) => {
            let _ = write!(
                out,
                "\n\nClients (T000, CCCATEGORY P = production, T = test, C = customizing):\n{}",
                markdown_table(&clients)
            );
        }
        Err(error) => {
            let _ = write!(out, "\n\nClients: unavailable ({error:#})");
        }
    }
    match query(
        adt,
        "SELECT component, release, extrelease, comp_type FROM cvers",
        500,
    )
    .await
    {
        Ok(components) => {
            let release = |name: &str| {
                components
                    .rows
                    .iter()
                    .find(|row| row.first().is_some_and(|c| c.eq_ignore_ascii_case(name)))
                    .map(|row| {
                        format!(
                            "{} SP {}",
                            row.get(1).cloned().unwrap_or_default(),
                            row.get(2).cloned().unwrap_or_default()
                        )
                    })
            };
            let kind = if let Some(s4) = release("S4CORE") {
                format!("S/4HANA (S4CORE {s4})")
            } else if let Some(appl) = release("SAP_APPL") {
                format!("ECC / Business Suite (SAP_APPL {appl})")
            } else {
                "NetWeaver / ABAP Platform without ERP application".to_string()
            };
            let _ = write!(out, "\nSystem type: {kind}");
            if let Some(basis) = release("SAP_BASIS") {
                let _ = write!(out, "\nSAP_BASIS: {basis}");
            }
            if opt_bool(args, "includeComponents") {
                let _ = write!(
                    out,
                    "\n\nSoftware components (CVERS):\n{}",
                    markdown_table(&components)
                );
            }
        }
        Err(error) => {
            let _ = write!(out, "\nSystem type: unavailable ({error:#})");
        }
    }
    if let Ok(zone) = query(adt, "SELECT * FROM ttzcu", 1).await
        && let Some(row) = zone.rows.first()
    {
        let fields: Vec<String> = zone
            .columns
            .iter()
            .zip(row)
            .map(|(column, value)| format!("{column}={value}"))
            .collect();
        let _ = write!(out, "\nTime zone (TTZCU): {}", fields.join(", "));
    }
    Ok(out)
}

/// Replaces the single occurrence of `old` in `source` by `new`, keeping
/// the source's line endings.
fn replace_once(source: &str, old: &str, new: &str) -> Result<String> {
    let crlf = source.contains("\r\n");
    let text = normalize_newlines(source);
    let (old, new) = (normalize_newlines(old), normalize_newlines(new));
    let updated = if old.is_empty() {
        if !text.trim().is_empty() {
            bail!("oldString is empty but the source is not; give the exact text to replace");
        }
        new
    } else {
        match text.matches(old.as_str()).count() {
            1 => text.replacen(old.as_str(), &new, 1),
            0 => bail!(
                "oldString was not found in the inactive source; read it again with \
                 get_object_source (version inactive) and copy the text exactly"
            ),
            count => bail!(
                "oldString occurs {count} times; add surrounding lines so it matches exactly once"
            ),
        }
    };
    Ok(if crlf {
        updated.replace('\n', "\r\n")
    } else {
        updated
    })
}

async fn replace_string(adt: &Adt, args: &Map<String, Value>) -> Result<String> {
    let old = raw_str(args, "oldString")?;
    let new = raw_str(args, "newString")?;
    let (object, others) = target(adt, args).await?;
    let source_uri = object.source_uri(opt_str(args, "include"));
    let _guard = adt.edit_lock.lock().await;
    let current = read_source(adt, &source_uri, "inactive").await?;
    let updated = replace_once(&current, old, new)?;

    let lock = adt
        .client
        .send(
            Call::post(&object.uri)
                .query("_action", "LOCK")
                .query("accessMode", "MODIFY")
                .accept("application/*,application/vnd.sap.as+xml;charset=UTF-8;dataname=com.sap.adt.lock.result")
                .session(Session::Stateful),
        )
        .await
        .with_context(|| format!("could not lock {}", object.label()))?;
    let (handle, locked_in) = {
        let document = xml::parse(&lock, "lock result")?;
        let data = xml::descendants(document.root_element(), "DATA")
            .next()
            .ok_or_else(|| anyhow!("SAP sent no lock handle"))?;
        (
            xml::child_text(data, "LOCK_HANDLE"),
            xml::child_text(data, "CORRNR"),
        )
    };
    let transport = opt_str(args, "transport")
        .map(str::to_ascii_uppercase)
        .or_else(|| (!locked_in.is_empty()).then(|| locked_in.clone()));
    let mut save = Call::put(&source_uri)
        .query("lockHandle", handle.clone())
        .body("text/plain; charset=utf-8", updated)
        .session(Session::Stateful);
    if let Some(transport) = &transport {
        save = save.query("corrNr", transport.clone());
    }
    let saved = adt.client.send(save).await;
    let unlocked = adt
        .client
        .send(
            Call::post(&object.uri)
                .query("_action", "UNLOCK")
                .query("lockHandle", handle)
                .session(Session::Stateful),
        )
        .await;
    adt.client.drop_session().await;
    saved.with_context(|| {
        format!(
            "could not save {} (if a transport request is required, check \
             get_object_transport_status and pass the approved transport)",
            object.label()
        )
    })?;

    let verified = read_source(adt, &source_uri, "inactive")
        .await
        .map(|source| normalize_newlines(&source).contains(&normalize_newlines(new)))
        .unwrap_or(false);
    let mut out = format!(
        "Saved {} ({source_uri}) as inactive version",
        object.label()
    );
    if let Some(transport) = &transport {
        let _ = write!(out, " in transport request {transport}");
    }
    out.push('.');
    if !verified {
        out.push_str("\nWarning: the saved source could not be verified; read it again with get_object_source (version inactive).");
    }
    if let Err(error) = unlocked {
        let _ = write!(out, "\nWarning: unlocking failed: {error:#}");
    }
    out.push_str("\nNext: get_abap_diagnostics, then activate_object.");
    out.push_str(&others);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defines_tools_with_object_schemas_and_hides_edit_tool_when_disabled() {
        let tools = definitions(true);
        assert!(
            tools
                .iter()
                .all(|(_, _, schema)| schema["type"] == "object")
        );
        assert!(
            tools
                .iter()
                .any(|(name, ..)| *name == "replace_string_in_abap_object")
        );
        let read_only = definitions(false);
        assert_eq!(read_only.len(), tools.len() - 1);
        assert!(
            !read_only
                .iter()
                .any(|(name, ..)| name.starts_with("replace"))
        );
    }

    #[test]
    fn maps_object_types_for_search_and_filter() {
        assert_eq!(search_type("func"), ("FUGR".into(), "FUGR/FF".into()));
        assert_eq!(search_type("PROG/I"), ("PROG".into(), "PROG/I".into()));
        assert!(type_matches("PROG/I", "PROG"));
        assert!(type_matches("FUGR/FF", "FUGR/FF"));
        assert!(!type_matches("FUGR/FF", "FUGR/F"));
        assert!(!type_matches("CLAS/OC", "PROG"));
    }

    #[test]
    fn rejects_unbounded_patterns() {
        assert!(check_bounded("Z*").is_err());
        assert!(check_bounded("y**").is_err());
        assert!(check_bounded("*").is_err());
        assert!(check_bounded("Z*INVOICE*").is_ok());
        assert!(check_bounded("ZTEST").is_ok());
        assert!(wildcard_regex("Z*ORD?R").is_match("zmy_order"));
        assert!(!wildcard_regex("Z*").is_match("CL_X"));
    }

    #[test]
    fn parses_search_results_including_old_name_format() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><adtcore:objectReferences xmlns:adtcore="http://www.sap.com/adt/core">
<adtcore:objectReference adtcore:uri="/sap/bc/adt/programs/programs/ztest" adtcore:type="PROG/P" adtcore:name="ZTEST" adtcore:packageName="$TMP" adtcore:description="Test"/>
<adtcore:objectReference adtcore:uri="/sap/bc/adt/programs/programs/zold" adtcore:type="PROG/P" adtcore:name="ZOLD (Old report)"/>
</adtcore:objectReferences>"#;
        let results = parse_search_results(body).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].package, "$TMP");
        assert_eq!(results[1].name, "ZOLD");
        assert_eq!(results[1].description, "Old report");
    }

    #[test]
    fn builds_source_uris() {
        let class = Object {
            name: "ZCL_X".into(),
            kind: "CLAS/OC".into(),
            uri: "/sap/bc/adt/oo/classes/zcl_x".into(),
            ..Object::default()
        };
        assert_eq!(
            class.source_uri(None),
            "/sap/bc/adt/oo/classes/zcl_x/source/main"
        );
        assert_eq!(
            class.source_uri(Some("testclasses")),
            "/sap/bc/adt/oo/classes/zcl_x/includes/testclasses"
        );
        let program = Object {
            uri: "/sap/bc/adt/programs/programs/ztest".into(),
            ..Object::default()
        };
        assert_eq!(
            program.source_uri(Some("testclasses")),
            "/sap/bc/adt/programs/programs/ztest/source/main"
        );
    }

    #[test]
    fn selects_line_ranges_and_methods() {
        let source = "a\nb\nc\nd";
        assert_eq!(
            line_range(source, None, None),
            ("4 lines".into(), source.into())
        );
        assert_eq!(
            line_range(source, Some(2), Some(2)),
            ("lines 2-3 of 4".into(), "b\nc".into())
        );
        assert!(line_range(source, Some(9), None).1.is_empty());
        let class = "CLASS zcl IMPLEMENTATION.\n  METHOD run.\n    x = 1.\n  ENDMETHOD.\n  method IF_A~DO .\n  endmethod.\nENDCLASS.";
        assert_eq!(
            extract_method(class, "RUN"),
            Some((2, "  METHOD run.\n    x = 1.\n  ENDMETHOD.".into()))
        );
        assert_eq!(
            extract_method(class, "if_a~do").map(|(line, _)| line),
            Some(5)
        );
        assert_eq!(extract_method(class, "missing"), None);
    }

    #[test]
    fn parses_usages_and_snippets() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><usageReferences:usageReferenceResult xmlns:usageReferences="http://www.sap.com/adt/ris/usageReferences" xmlns:adtcore="http://www.sap.com/adt/core">
<usageReferences:referencedObjects>
<usageReferences:referencedObject uri="/sap/bc/adt/packages/ztest" isResult="false"><usageReferences:adtObject adtcore:name="ZTEST" adtcore:type="DEVC/K"/></usageReferences:referencedObject>
<usageReferences:referencedObject uri="/sap/bc/adt/programs/programs/zuse" isResult="true">
  <usageReferences:adtObject adtcore:name="ZUSE" adtcore:type="PROG/P" adtcore:description="User"><adtcore:packageRef adtcore:name="ZTEST"/></usageReferences:adtObject>
  <objectIdentifier>ABAPFullName;ZUSE</objectIdentifier>
</usageReferences:referencedObject>
</usageReferences:referencedObjects></usageReferences:usageReferenceResult>"#;
        let usages = parse_usages(body).unwrap();
        assert_eq!(
            usages,
            vec![Usage {
                name: "ZUSE".into(),
                kind: "PROG/P".into(),
                description: "User".into(),
                package: "ZTEST".into(),
                uri: "/sap/bc/adt/programs/programs/zuse".into(),
                identifier: "ABAPFullName;ZUSE".into(),
            }]
        );
        let snippets = r#"<u:usageSnippetResult xmlns:u="x"><u:codeSnippetObjects><u:codeSnippetObject><u:objectIdentifier>ABAPFullName;ZUSE</u:objectIdentifier><u:codeSnippets><u:codeSnippet uri="/sap/bc/adt/programs/programs/zuse/source/main#start=12,4" matches="4-10"><u:content>CALL METHOD x.</u:content></u:codeSnippet></u:codeSnippets></u:codeSnippetObject></u:codeSnippetObjects></u:usageSnippetResult>"#;
        assert_eq!(
            parse_snippets(snippets).unwrap(),
            vec![(
                "ABAPFullName;ZUSE".into(),
                vec!["line 12: CALL METHOD x.".into()]
            )]
        );
    }

    #[test]
    fn parses_query_results_into_rows() {
        let body = r#"<?xml version="1.0" encoding="utf-8"?><dataPreview:tableData xmlns:dataPreview="http://www.sap.com/adt/dataPreview">
<dataPreview:totalRows>3</dataPreview:totalRows>
<dataPreview:columns><dataPreview:metadata dataPreview:name="MATNR" dataPreview:type="C"/><dataPreview:dataSet><dataPreview:data>M1</dataPreview:data><dataPreview:data>M|2</dataPreview:data></dataPreview:dataSet></dataPreview:columns>
<dataPreview:columns><dataPreview:metadata dataPreview:name="MTART"/><dataPreview:dataSet><dataPreview:data>FERT</dataPreview:data><dataPreview:data></dataPreview:data></dataPreview:dataSet></dataPreview:columns>
</dataPreview:tableData>"#;
        let result = parse_query_result(body).unwrap();
        assert_eq!(result.total, Some(3));
        assert_eq!(result.columns, vec!["MATNR", "MTART"]);
        assert_eq!(result.rows, vec![vec!["M1", "FERT"], vec!["M|2", ""]]);
        assert_eq!(
            markdown_table(&result),
            "| MATNR | MTART |\n|---|---|\n| M1 | FERT |\n| M\\|2 |  |"
        );
    }

    #[test]
    fn parses_check_messages() {
        let body = r#"<chkrun:checkRunReports xmlns:chkrun="http://www.sap.com/adt/checkrun"><chkrun:checkReport><chkrun:checkMessageList>
<chkrun:checkMessage chkrun:uri="/sap/bc/adt/programs/programs/ztest/source/main#start=5,2" chkrun:type="E" chkrun:shortText="Field X is unknown"/>
</chkrun:checkMessageList></chkrun:checkReport></chkrun:checkRunReports>"#;
        assert_eq!(
            parse_check_messages(body).unwrap(),
            vec![CheckMessage {
                severity: "E".into(),
                line: Some(5),
                column: Some(2),
                text: "Field X is unknown".into(),
                uri: "/sap/bc/adt/programs/programs/ztest/source/main".into(),
            }]
        );
    }

    #[test]
    fn parses_activation_results_and_inactive_objects() {
        assert_eq!(parse_activation("").unwrap(), (true, vec![], vec![]));
        let failed = r#"<chkl:messages xmlns:chkl="http://www.sap.com/abapxml/checklist"><msg objDescr="Program ZTEST" type="E" line="3"><shortText><txt>Field "FOO" is unknown.</txt></shortText></msg></chkl:messages>"#;
        let (success, messages, _) = parse_activation(failed).unwrap();
        assert!(!success);
        assert_eq!(
            messages,
            vec![r#"[E] Program ZTEST: line 3: Field "FOO" is unknown."#]
        );
        let inactive = r#"<ioc:inactiveObjects xmlns:ioc="http://www.sap.com/abapxml/inactiveCtsObjects" xmlns:adtcore="http://www.sap.com/adt/core">
<ioc:entry><ioc:object ioc:user="DEV"><ioc:ref adtcore:uri="/sap/bc/adt/oo/classes/zcl_test" adtcore:type="CLAS/OC" adtcore:name="ZCL_TEST"/></ioc:object>
<ioc:transport><ioc:ref adtcore:name="DEVK900001"/></ioc:transport></ioc:entry>
<ioc:entry><ioc:object/><ioc:transport><ioc:ref adtcore:uri="/sap/bc/adt/cts/transportrequests/DEVK900001" adtcore:name="DEVK900001"/></ioc:transport></ioc:entry>
</ioc:inactiveObjects>"#;
        let document = xml::parse(inactive, "test").unwrap();
        assert_eq!(
            parse_inactive(&document),
            vec!["ZCL_TEST (CLAS/OC) /sap/bc/adt/oo/classes/zcl_test [transport DEVK900001]"]
        );
    }

    #[test]
    fn parses_unit_test_results() {
        let body = r#"<aunit:runResult xmlns:aunit="http://www.sap.com/adt/aunit" xmlns:adtcore="http://www.sap.com/adt/core"><program adtcore:name="ZCL_X"><testClasses>
<testClass adtcore:name="LTC_X"><testMethods>
<testMethod adtcore:name="OK" executionTime="0.01"/>
<testMethod adtcore:name="BAD" executionTime="0.02"><alerts><alert kind="failedAssertion" severity="critical"><title>Expected 1, got 2</title><details><detail text="Different values"/></details><stack><stackEntry adtcore:uri="/sap/x#start=9,0" adtcore:description="LTC_X->BAD"/></stack></alert></alerts></testMethod>
</testMethods></testClass></testClasses></program></aunit:runResult>"#;
        let (methods, general) = parse_unit_results(body).unwrap();
        assert!(general.is_empty());
        assert_eq!(methods.len(), 2);
        assert!(methods[0].alerts.is_empty());
        assert_eq!(
            methods[1].alerts,
            vec![
                "failedAssertion (critical): Expected 1, got 2\n      Different values\n      at LTC_X->BAD /sap/x#start=9,0"
            ]
        );
    }

    #[test]
    fn parses_atc_worklists_and_timestamps() {
        assert_eq!(iso_seconds("1970-01-02T00:00:01Z"), Some(86401));
        assert_eq!(iso_seconds("2024-03-01T10:20:30.5Z"), Some(1709288430));
        assert_eq!(iso_seconds("yesterday"), None);
        let body = r#"<atcworklist:worklist xmlns:atcworklist="http://www.sap.com/adt/atc/worklist" xmlns:atcobject="http://www.sap.com/adt/atc/object" xmlns:atcfinding="http://www.sap.com/adt/atc/finding" xmlns:adtcore="http://www.sap.com/adt/core"><atcworklist:objects>
<atcobject:object adtcore:name="ZTEST" adtcore:type="PROG"><atcobject:findings>
<atcfinding:finding atcfinding:location="/sap/bc/adt/programs/programs/ztest/source/main#start=7,0" atcfinding:priority="2" atcfinding:checkTitle="Performance" atcfinding:messageTitle="SELECT in loop"/>
<atcfinding:finding atcfinding:location="/sap/x" atcfinding:priority="1" atcfinding:checkTitle="Syntax" atcfinding:messageTitle="Error"/>
</atcobject:findings></atcobject:object></atcworklist:objects></atcworklist:worklist>"#;
        let findings = parse_worklist(body).unwrap();
        assert_eq!(findings[0].priority, 1);
        assert_eq!(findings[0].line, None);
        assert_eq!(findings[1].line.as_deref(), Some("7"));
        assert_eq!(findings[1].object, "ZTEST (PROG)");
    }

    #[test]
    fn describes_transport_checks_and_requests() {
        let object = Object {
            name: "ZTEST".into(),
            kind: "PROG/P".into(),
            ..Object::default()
        };
        let locked = r#"<asx:abap xmlns:asx="http://www.sap.com/abapxml" version="1.0"><asx:values><DATA><DEVCLASS>ZPKG</DEVCLASS><RECORDING>X</RECORDING><LOCKS><CTS_OBJECT_LOCK><LOCK_HOLDER><REQ_HEADER><TRKORR>DEVK900042</TRKORR></REQ_HEADER></LOCK_HOLDER></CTS_OBJECT_LOCK></LOCKS></DATA></asx:values></asx:abap>"#;
        let text = describe_transport_check(&object, locked).unwrap();
        assert!(text.starts_with("ZTEST (PROG/P): locked in transport request DEVK900042."));
        let local = r#"<asx:abap xmlns:asx="http://www.sap.com/abapxml"><asx:values><DATA><DEVCLASS>$TMP</DEVCLASS></DATA></asx:values></asx:abap>"#;
        assert!(
            describe_transport_check(&object, local)
                .unwrap()
                .contains("local object")
        );

        let requests = r#"<tm:root xmlns:tm="http://www.sap.com/cts/adt/tm"><tm:workbench><tm:target tm:name="QAS"><tm:modifiable>
<tm:request tm:number="DEVK900042" tm:owner="DEV" tm:desc="Fix" tm:status="D"><tm:task tm:number="DEVK900043" tm:owner="DEV" tm:desc="Fix"><tm:abap_object tm:pgmid="R3TR" tm:type="PROG" tm:name="ZTEST"/></tm:task></tm:request>
</tm:modifiable></tm:target></tm:workbench></tm:root>"#;
        let text = describe_user_transports(requests).unwrap();
        assert!(text.contains("DEVK900042 [D] DEV - Fix"));
        assert!(text.contains("(1 objects) (workbench, modifiable, target QAS)"));
    }

    #[test]
    fn finds_version_links_and_parses_revisions() {
        assert_eq!(
            follow_url("/sap/bc/adt/programs/programs/z", "source/main/versions"),
            "/sap/bc/adt/programs/programs/z/source/main/versions"
        );
        assert_eq!(
            follow_url("/sap/bc/adt/oo/classes/z", "./z/includes/main/versions"),
            "/sap/bc/adt/oo/classes/z/includes/main/versions"
        );
        assert_eq!(follow_url("/x", "/sap/bc/adt/y"), "/sap/bc/adt/y");
        let structure = r#"<class:abapClass xmlns:class="http://www.sap.com/adt/oo/classes" xmlns:atom="http://www.w3.org/2005/Atom" adtcore:name="ZCL" xmlns:adtcore="http://www.sap.com/adt/core">
<class:include class:includeType="main"><atom:link href="source/main/versions" rel="http://www.sap.com/adt/relations/versions"/></class:include></class:abapClass>"#;
        assert_eq!(
            versions_link(structure, "/sap/bc/adt/oo/classes/zcl", "main")
                .unwrap()
                .as_deref(),
            Some("/sap/bc/adt/oo/classes/zcl/source/main/versions")
        );
        let feed = r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom" xmlns:adtcore="http://www.sap.com/adt/core"><atom:entry><atom:author><atom:name>DEV</atom:name></atom:author><atom:content type="text/plain" src="/sap/bc/adt/programs/programs/z/source/main/versions/20240101/00001/content"/><atom:link href="/sap/bc/adt/cts/transportrequests/DEVK900001" rel="related" type="application/vnd.sap.adt.transportrequests.v1+xml" adtcore:name="DEVK900001"/><atom:title>Version 1</atom:title><atom:updated>2024-01-01T10:00:00Z</atom:updated></atom:entry></atom:feed>"#;
        assert_eq!(
            parse_revisions(feed).unwrap(),
            vec![Revision {
                uri: "/sap/bc/adt/programs/programs/z/source/main/versions/20240101/00001/content"
                    .into(),
                title: "Version 1".into(),
                date: "2024-01-01T10:00:00Z".into(),
                author: "DEV".into(),
                transport: "DEVK900001".into(),
            }]
        );
    }

    #[test]
    fn parses_dumps_feed() {
        let feed = r#"<atom:feed xmlns:atom="http://www.w3.org/2005/Atom"><atom:entry><atom:author><atom:name>DEV</atom:name></atom:author><atom:category term="COMPUTE_INT_ZERODIVIDE" label="ABAP runtime error"/><atom:id>/sap/bc/adt/runtime/dump/1</atom:id><atom:summary type="html">&lt;p&gt;Division by zero&lt;/p&gt;</atom:summary><atom:title>Runtime error</atom:title><atom:updated>2024-01-01T10:00:00Z</atom:updated></atom:entry></atom:feed>"#;
        let dumps = parse_dumps(feed).unwrap();
        assert_eq!(dumps[0].error, "COMPUTE_INT_ZERODIVIDE");
        assert_eq!(dumps[0].author, "DEV");
        assert_eq!(xml::html_to_text(&dumps[0].summary), "Division by zero");
    }

    #[test]
    fn replaces_exactly_one_occurrence_keeping_line_endings() {
        assert_eq!(
            replace_once("a\r\nb\r\nc", "b\nc", "B\nC").unwrap(),
            "a\r\nB\r\nC"
        );
        assert!(
            replace_once("x x", "x", "y")
                .unwrap_err()
                .to_string()
                .contains("2 times")
        );
        assert!(replace_once("x", "z", "y").is_err());
        assert_eq!(replace_once("  \n", "", "REPORT z.").unwrap(), "REPORT z.");
        assert!(replace_once("REPORT z.", "", "x").is_err());
    }
}
