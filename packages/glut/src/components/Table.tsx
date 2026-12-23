import type { ComponentProps, ReactNode } from "react";
import { classes } from "../classes.ts";
import { Icon } from "./Icon.tsx";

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
  /** Its header is a button that sorts by it; the application orders the rows. */
  sortable?: boolean;
  cell: (row: Row) => ReactNode;
}

export interface Sorting {
  /** The key of the column. */
  key: string;
  descending: boolean;
}

export interface DataTableProps<Row> {
  /** Names the table for screen readers. */
  label: string;
  columns: Column<Row>[];
  rows: Row[];
  rowKey: (row: Row) => string | number;
  /** The key of the highlighted row. */
  selected?: string | number;
  /** How the rows are ordered. */
  sorting?: Sorting;
  /** Called with the new order when a sortable header is pressed. */
  onSort?: (sorting: Sorting) => void;
  /** Shown instead of the rows when there are none. */
  empty?: ReactNode;
}

/** Records, one per row. */
export function DataTable<Row>(props: DataTableProps<Row>) {
  const { label, columns, rows, rowKey, selected, sorting, onSort, empty } = props;
  return (
    <Table aria-label={label}>
      <thead>
        <tr>
          {columns.map(({ key, header, numeric, sortable }) => {
            const sorted = sorting?.key === key ? sorting : undefined;
            return (
              <th
                key={key}
                scope="col"
                className={numeric ? "num" : undefined}
                aria-sort={sorted && (sorted.descending ? "descending" : "ascending")}
              >
                {sortable && onSort ? (
                  <button
                    type="button"
                    className="g-table__sort"
                    onClick={() => onSort({ key, descending: sorted ? !sorted.descending : false })}
                  >
                    {header}
                    <Icon>
                      <path d={sorted?.descending ? "M6 8l4 4 4-4" : "M6 12l4-4 4 4"} />
                    </Icon>
                  </button>
                ) : (
                  header
                )}
              </th>
            );
          })}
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
