import { useEffect, useRef, useState } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";

export interface TypeaheadOption {
  value: string;
  label: string;
  /** More text to find it by, shown next to the label. */
  detail?: string;
  /** Why it cannot be chosen. */
  problem?: string;
}

/** Entries shown at once; typing narrows a longer list. */
const MAX_SHOWN = 200;

/** The options that contain all words, those starting with the text first. */
export function matchingOptions(options: TypeaheadOption[], query: string): TypeaheadOption[] {
  const text = query.trim().toLowerCase();
  if (text === "") return options;
  const words = text.split(/\s+/);
  const found = options.filter(({ label, detail }) => {
    const all = `${label} ${detail ?? ""}`.toLowerCase();
    return words.every((word) => all.includes(word));
  });
  const first = ({ label, detail }: TypeaheadOption) =>
    label.toLowerCase().startsWith(text) || detail?.toLowerCase().startsWith(text);
  return [...found.filter(first), ...found.filter((option) => !first(option))];
}

export interface TypeaheadLabels {
  noMatch: string;
  /** Below a list that is cut off, with the number of entries left out. */
  more: (count: number) => string;
}

const LABELS: TypeaheadLabels = {
  noMatch: "No match",
  more: (count) => `${count} more, type to narrow the list`,
};

export interface TypeaheadProps {
  /** For the label of the field. */
  id: string;
  /** Without options any text can be typed. */
  options: TypeaheadOption[] | null;
  /** The chosen option's value, or the text without options. */
  value: string;
  /** Shown for a value that is no option. */
  text?: string;
  placeholder?: string;
  /** The id of a hint. */
  describedBy?: string;
  /** The value is wrong; the reason belongs into the hint. */
  invalid?: boolean;
  disabled?: boolean;
  onFocus?: () => void;
  onChange: (value: string) => void;
  /** Opens the list above the field, for a field at the bottom of the window. */
  above?: boolean;
  /** As high as a small button, without a border and only as wide as the value, for toolbars. */
  quiet?: boolean;
  /** Names a field without a visible label; the tooltip shows it with the value. */
  label?: string;
  labels?: Partial<TypeaheadLabels>;
}

/**
 * A text field that filters a list while typing. Only entries of the list can
 * be chosen; other text is dropped.
 */
export function Typeahead(props: TypeaheadProps) {
  const { id, options, value, placeholder, describedBy, onChange } = props;
  const labels = useLabels("typeahead", LABELS, props.labels);
  // The typed text, null while the chosen value is shown.
  const [query, setQuery] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [marked, setMarked] = useState(0);
  const list = useRef<HTMLUListElement>(null);

  const shown = options?.find((option) => option.value === value)?.label ?? props.text ?? value;
  const matches = options ? matchingOptions(options, query ?? "") : [];
  const visible = matches.slice(0, MAX_SHOWN);
  const expanded = open && options !== null;

  useEffect(() => {
    if (expanded) list.current?.children[marked]?.scrollIntoView?.({ block: "nearest" });
  }, [expanded, marked]);

  const show = () => {
    if (open || !options) return;
    setMarked(Math.max(0, options.slice(0, MAX_SHOWN).findIndex((option) => option.value === value)));
    setOpen(true);
  };
  const close = () => {
    setOpen(false);
    setQuery(null);
  };
  const choose = (option: TypeaheadOption | undefined) => {
    if (!option || option.problem) return;
    close();
    if (option.value !== value) onChange(option.value);
  };

  return (
    <div className={classes("g-typeahead", props.quiet && "g-typeahead--quiet")}>
      <input
        id={id}
        className={classes("g-input", props.quiet && "g-input--quiet")}
        aria-label={props.label}
        title={props.label && `${props.label}: ${shown}`}
        role={options ? "combobox" : undefined}
        aria-autocomplete={options ? "list" : undefined}
        aria-expanded={options ? expanded : undefined}
        aria-controls={expanded ? `${id}-list` : undefined}
        aria-activedescendant={expanded && visible[marked] ? `${id}-${marked}` : undefined}
        aria-describedby={describedBy}
        aria-invalid={props.invalid || undefined}
        disabled={props.disabled}
        autoComplete="off"
        spellCheck={false}
        placeholder={placeholder}
        value={options ? (query ?? shown) : shown}
        onFocus={(event) => {
          props.onFocus?.();
          if (options) event.target.select();
          show();
        }}
        onClick={show}
        onBlur={() => {
          const text = query?.trim().toLowerCase();
          const exact = options?.filter(
            ({ label, detail }) => label.toLowerCase() === text || detail?.toLowerCase() === text,
          );
          if (text && exact?.length === 1) choose(exact[0]);
          close();
        }}
        onChange={(event) => {
          if (!options) return onChange(event.target.value);
          setQuery(event.target.value);
          setMarked(0);
          setOpen(true);
        }}
        onKeyDown={(event) => {
          if (!options) return;
          if (event.key === "ArrowDown" || event.key === "ArrowUp") {
            event.preventDefault();
            if (!open) return show();
            const step = event.key === "ArrowDown" ? 1 : -1;
            setMarked(Math.min(visible.length - 1, Math.max(0, marked + step)));
          } else if (event.key === "Enter" && expanded) {
            event.preventDefault();
            choose(visible[marked]);
          } else if (event.key === "Escape" && expanded) {
            event.preventDefault();
            close();
          }
        }}
      />
      {expanded && (
        <div
          className={classes("g-typeahead__popup", props.above && "g-typeahead__popup--above")}
          // The field keeps the focus, also when the list is scrolled.
          onMouseDown={(event) => event.preventDefault()}
        >
          <ul className="g-typeahead__list" id={`${id}-list`} role="listbox" ref={list}>
            {visible.map((option, index) => (
              <li
                key={option.value}
                id={`${id}-${index}`}
                className="g-typeahead__option"
                role="option"
                aria-selected={index === marked}
                aria-disabled={option.problem !== undefined}
                data-chosen={option.value === value || undefined}
                onMouseMove={() => index !== marked && setMarked(index)}
                onClick={() => choose(option)}
              >
                <span>{option.label}</span>
                {(option.problem ?? option.detail) && (
                  <span className="g-typeahead__detail">{option.problem ?? option.detail}</span>
                )}
              </li>
            ))}
          </ul>
          {matches.length === 0 && <p className="g-typeahead__note">{labels.noMatch}</p>}
          {matches.length > MAX_SHOWN && (
            <p className="g-typeahead__note">{labels.more(matches.length - MAX_SHOWN)}</p>
          )}
        </div>
      )}
    </div>
  );
}
