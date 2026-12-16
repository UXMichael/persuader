# ABAP SQL syntax for run_sql_query

ABAP SQL (Open SQL) differs from standard SQL. Follow these rules, otherwise the
query fails with a syntax error.

## Field names

- Never guess field names. Read the table definition first
  (`get_object_source` with objectType TABL, version active) or the data element.

## Limiting rows

- Use the `maxRows` argument of `run_sql_query`.
- Not supported: `LIMIT n`, `SELECT TOP n`. `UP TO n ROWS` is ignored.

## ORDER BY

- Use `ORDER BY field DESCENDING` / `ASCENDING`, not `DESC` / `ASC`.

## Operators

- Supported: `AND`, `OR`, `NOT`, `IN ( ... )`, `BETWEEN`, `IS NULL`,
  `IS NOT NULL`, `LIKE 'A%'`.
- Not supported: `&&`, `||`, `CONTAINS`.

## Functions and aggregates

- Functions need spaces inside the parentheses: `SUM( netwr )`, `COUNT( * )`,
  `MAX( erdat )`, `UPPER( name1 )`, `SUBSTRING( matnr, 1, 4 )`,
  `ROUND( netwr, 2 )`, `COALESCE( a, b )`, `ADD_DAYS( erdat, 7 )`.
  `SUM(netwr)` without spaces is a parser error.
- `DISTINCT`, `GROUP BY`, `HAVING`, `UNION`, `UNION ALL` and `CASE` work.
  Computed columns need an alias (`AS total`).
- Not supported: window functions (`OVER`, `PARTITION BY`, `LAG`, `LEAD`),
  `YEAR()`, `MONTH()`, `EXTRACT()`, `CURRENT_DATE`.

## Joins and subqueries

- Columns of joined tables use a tilde, not a dot: `a~vbeln`, not `a.vbeln`.
- `FROM vbak AS a INNER JOIN vbap AS b ON a~vbeln = b~vbeln`
- `LEFT OUTER JOIN` and `RIGHT OUTER JOIN` work, `FULL OUTER JOIN` does not
  (combine a left and a right join with `UNION`).
- Subqueries: `IN ( SELECT ... )`, `EXISTS ( SELECT ... )`, `ANY`, `ALL`.

## Literals and values

- Strings use single quotes: `WHERE mtart = 'FERT'`.
- Dates are `YYYYMMDD` strings: `WHERE erdat >= '20240101'`.
- Keys are stored with leading zeros: material `'000000000000004711'`,
  customer `'0000001000'`.
- The client (MANDT) is applied automatically; do not filter on it.

## Example

```sql
SELECT a~vbeln, a~erdat, b~matnr, SUM( b~kwmeng ) AS quantity
  FROM vbak AS a INNER JOIN vbap AS b ON a~vbeln = b~vbeln
  WHERE a~erdat >= '20240101'
  GROUP BY a~vbeln, a~erdat, b~matnr
  ORDER BY a~erdat DESCENDING
```

Adapted from the ABAP SQL guide of the VS Code extension "ABAP remote
filesystem" by Marcello Urbani (MIT license).
