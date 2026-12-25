import { useEffect, useId, useRef, useState, type DragEvent, type KeyboardEvent, type ReactNode } from "react";
import { classes } from "../classes.ts";
import { useLabels } from "../labels.ts";
import type { TaskState } from "./TaskList.tsx";

export interface KanbanCard {
  id: string;
  title: string;
  /** What kind of work it is, for example a `Badge`. */
  kind?: ReactNode;
  /** A short number or key next to the kind. */
  number?: string;
  /** One line about where it belongs. */
  detail?: string;
  /** What happens with it right now, as a word with a color. */
  state?: TaskState;
  /** Small facts at the bottom, such as "3 comments". */
  facts?: readonly string[];
}

export interface KanbanLane {
  id: string;
  title: string;
  /** Who moves cards here, or what that causes. */
  hint?: string;
  cards: readonly KanbanCard[];
  /** A button next to the title. */
  action?: ReactNode;
}

export interface KanbanBoardLabels {
  empty: string;
  /** How to move a card without a mouse. */
  keys: string;
  moved: (card: string, lane: string) => string;
}

const LABELS: KanbanBoardLabels = {
  empty: "Nothing here",
  keys: "Alt and an arrow key move the card.",
  moved: (card, lane) => `${card} is now in ${lane}.`,
};

export interface KanbanBoardProps {
  /** Names the board for screen readers. */
  label: string;
  lanes: readonly KanbanLane[];
  /** The open card. */
  value: string | null;
  onChange: (card: string) => void;
  /** Moves a card in front of `before`, or to the end of the lane. Without it the cards stay where they are. */
  onMove?: (card: string, lane: string, before: string | null) => void;
  labels?: Partial<KanbanBoardLabels>;
  className?: string;
}

interface Place {
  lane: string;
  before: string | null;
}

/** The card that follows the pointer at `y`, so that a dropped one goes in front of it. */
function cardBelow(list: Element, y: number, dragged: string): string | null {
  for (const card of list.querySelectorAll<HTMLElement>("[data-card]")) {
    if (card.dataset.card === dragged) continue;
    const { top, height } = card.getBoundingClientRect();
    if (y < top + height / 2) return card.dataset.card!;
  }
  return null;
}

/** Work by its state: a lane for each state, and cards that move from left to right. */
export function KanbanBoard(props: KanbanBoardProps) {
  const { label, lanes, value, onChange, onMove, className } = props;
  const text = useLabels("kanbanBoard", LABELS, props.labels);
  const keys = useId();
  const board = useRef<HTMLDivElement>(null);
  const [dragged, setDragged] = useState<string | null>(null);
  const [place, setPlace] = useState<Place | null>(null);
  const [news, setNews] = useState("");
  // A card in another lane is another element, so the focus has to follow.
  const moved = useRef<string | null>(null);
  useEffect(() => {
    if (moved.current === null) return;
    const button = board.current?.querySelector<HTMLElement>(`[data-card="${CSS.escape(moved.current)}"] button`);
    if (button && button !== document.activeElement) button.focus();
    moved.current = null;
  }, [lanes]);

  const move = (card: KanbanCard, lane: KanbanLane, before: string | null) => {
    onMove?.(card.id, lane.id, before);
    setNews(text.moved(card.title, lane.title));
  };

  const onKeyDown = (event: KeyboardEvent, card: KanbanCard, laneIndex: number, index: number) => {
    if (!event.altKey || !onMove) return;
    const { cards } = lanes[laneIndex]!;
    const beside = { ArrowLeft: lanes[laneIndex - 1], ArrowRight: lanes[laneIndex + 1] }[event.key];
    if (beside) move(card, beside, null);
    else if (event.key === "ArrowUp" && index > 0) move(card, lanes[laneIndex]!, cards[index - 1]!.id);
    else if (event.key === "ArrowDown" && index < cards.length - 1) {
      move(card, lanes[laneIndex]!, cards[index + 2]?.id ?? null);
    } else if (!event.key.startsWith("Arrow")) return;
    else return event.preventDefault();
    moved.current = card.id;
    // Alt and the left arrow would go back in a browser.
    event.preventDefault();
  };

  const over = (event: DragEvent, lane: KanbanLane) => {
    if (dragged === null) return;
    event.preventDefault();
    event.dataTransfer.dropEffect = "move";
    const before = cardBelow(event.currentTarget, event.clientY, dragged);
    if (place?.lane !== lane.id || place.before !== before) setPlace({ lane: lane.id, before });
  };

  const drop = (event: DragEvent, lane: KanbanLane) => {
    if (dragged === null) return;
    event.preventDefault();
    const card = lanes.flatMap(({ cards }) => cards).find(({ id }) => id === dragged);
    if (card) move(card, lane, cardBelow(event.currentTarget, event.clientY, dragged));
    setDragged(null);
    setPlace(null);
  };

  return (
    <div ref={board} className={classes("g-kanban", className)} role="group" aria-label={label}>
      {lanes.map((lane, laneIndex) => (
        <section
          key={lane.id}
          className={classes("g-kanban__lane", place?.lane === lane.id && "g-kanban__lane--target")}
          aria-label={lane.title}
          onDragOver={(event) => over(event, lane)}
          onDragLeave={(event) => {
            if (!event.currentTarget.contains(event.relatedTarget as Node | null)) setPlace(null);
          }}
          onDrop={(event) => drop(event, lane)}
        >
          <header className="g-kanban__head">
            <h3 className="g-kanban__title">{lane.title}</h3>
            <span className="g-kanban__count">{lane.cards.length}</span>
            {lane.action}
          </header>
          {lane.hint && <p className="g-kanban__hint">{lane.hint}</p>}
          {lane.cards.length === 0 && <p className="g-kanban__empty">{text.empty}</p>}
          <ol className="g-kanban__cards">
            {lane.cards.map((card, index) => (
              <li
                key={card.id}
                data-card={card.id}
                className={classes(
                  "g-kanban__card",
                  card.id === value && "g-kanban__card--open",
                  card.id === dragged && "g-kanban__card--dragged",
                  place?.lane === lane.id && place.before === card.id && "g-kanban__card--below",
                )}
                draggable={onMove !== undefined}
                onDragStart={(event) => {
                  event.dataTransfer.effectAllowed = "move";
                  event.dataTransfer.setData("text/plain", card.title);
                  setDragged(card.id);
                }}
                onDragEnd={() => {
                  setDragged(null);
                  setPlace(null);
                }}
              >
                {(card.kind || card.number) && (
                  <div className="g-kanban__kind">
                    {card.kind}
                    {card.number && <span className="g-kanban__number">{card.number}</span>}
                  </div>
                )}
                {/* The button covers the whole card. */}
                <button
                  type="button"
                  className="g-kanban__name"
                  aria-current={card.id === value || undefined}
                  aria-describedby={onMove && keys}
                  onClick={() => onChange(card.id)}
                  onKeyDown={(event) => onKeyDown(event, card, laneIndex, index)}
                >
                  {card.title}
                </button>
                {card.detail && <span className="g-kanban__detail">{card.detail}</span>}
                {(card.state || (card.facts && card.facts.length > 0)) && (
                  <div className="g-kanban__facts">
                    {card.state && (
                      <span className={classes("g-tasks__state", card.state.tone && `g-tasks__state--${card.state.tone}`)}>
                        {card.state.label}
                      </span>
                    )}
                    {card.facts?.map((fact) => <span key={fact}>{fact}</span>)}
                  </div>
                )}
              </li>
            ))}
          </ol>
        </section>
      ))}
      {onMove && (
        <span id={keys} hidden>
          {text.keys}
        </span>
      )}
      <span className="g-visually-hidden" role="status">
        {news}
      </span>
    </div>
  );
}
