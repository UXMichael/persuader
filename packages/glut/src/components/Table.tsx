import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";

/** A table with its rows as children. For lists of records there is `DataTable`. */
export function Table({ className, ...props }: ComponentProps<"table">) {
  return <table className={classes("g-table", className)} {...props} />;
}

export interface Column<Row> {
  key: string;
  /** With the unit, if there is one. */
  header: ReactNode;
  /** Aligns numbers to the right. */
  numeric?: boolean;
  cell: (row: Row) => ReactNode;
}

export interface DataTableProps<Row> {
  /** Names the table for screen readers. */
  label: string;
  columns: Column<Row>[];
  rows: Row[];
  rowKey: (row: Row) => string | number;
  /** The key of the highlighted row. */
  selected?: string | number;
  /** Shown instead of the rows when there are none. */
  empty?: ReactNode;
}

/** Records, one per row. */
export function DataTable<Row>(props: DataTableProps<Row>) {
  const { label, columns, rows, rowKey, selected, empty } = props;
  return (
    <Table aria-label={label}>
      <thead>
        <tr>
          {columns.map(({ key, header, numeric }) => (
            <th key={key} scope="col" className={numeric ? "num" : undefined}>
              {header}
            </th>
          ))}
        </tr>
      </thead>
      <tbody>
        {rows.map((row) => {
          const id = rowKey(row);
          return (
            <tr key={id} aria-selected={(selected !== undefined && id === selected) || undefined}>
              {columns.map(({ key, numeric, cell }) => (
                <td key={key} className={numeric ? "num" : undefined}>
                  {cell(row)}
                </td>
              ))}
            </tr>
          );
        })}
        {rows.length === 0 && empty && (
          <tr>
            <td colSpan={columns.length}>{empty}</td>
          </tr>
        )}
      </tbody>
    </Table>
  );
}
