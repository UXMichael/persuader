// The projects the app knows, and the Kanban boards of each. A board belongs to one
// project: its team works in it, with its config.
import { Badge, Button, Entry, EntryList, Panel, SummaryCard, SummaryGrid } from "@uxmichael/glut";
import { useEffect, useState } from "react";
import { chooseFolder, LANES, listBoards, type Board } from "./api";
import { statusOf, teamName } from "./BoardsView";
import type { Boards, ProjectBoards } from "./boards";
import { useTexts } from "./i18n";
import { useSettings } from "./settings";
import { folderName, type Report } from "./tasks";

export function ProjectsView(props: {
  /** The open ones; `project` is in front. */
  projects: string[];
  project: string | null;
  boards: Boards;
  reportOf: (project: string, board: string) => Report;
  onAdd: (project: string) => void;
  /** Brings a project to the front. */
  onShow: (project: string) => void;
  onClose: (project: string) => void;
  onRemove: (project: string) => void;
  onBoard: (project: string, board: string) => void;
  onNewBoard: (project: string) => void;
}) {
  const t = useTexts();
  const { projects, project, boards, reportOf, onAdd, onShow, onClose, onRemove, onBoard, onNewBoard } = props;
  const { settings } = useSettings();
  const closed = settings.projects.filter((path) => !projects.includes(path));
  const boardsOfClosed = useClosed(closed);

  const cardOf = (path: string, isOpen: boolean, board: Board) => {
    const status = statusOf(board, reportOf(path, board.id));
    const count = (lane: (typeof LANES)[number]) => board.items.filter((item) => item.lane === lane).length;
    return (
      <SummaryCard
        key={board.id}
        title={board.name}
        // Nobody works in a closed project.
        badge={isOpen && <Badge tone={status.tone}>{status.label}</Badge>}
        detail={board.team === null ? t("boards:team.none") : `${t("boards:team.label")}: ${teamName(board.team)}`}
        figures={LANES.map((lane) => ({ label: t(`boards:lane.${lane}`), value: count(lane) }))}
        onOpen={() => onBoard(path, board.id)}
      />
    );
  };

  const entryOf = (path: string, isOpen: boolean) => {
    const name = folderName(path);
    const found = isOpen ? boards.known[path] : boardsOfClosed[path];
    return (
      <Entry
        key={path}
        title={name}
        meta={path}
        badges={
          path === project ? (
            <Badge tone="brand">{t("projects:front")}</Badge>
          ) : isOpen ? (
            <Badge tone="ok">{t("projects:opened")}</Badge>
          ) : (
            <Badge>{t("projects:closed")}</Badge>
          )
        }
        description={
          found && found.problems.length > 0
            ? `${t("projects:unreadable")}: ${found.problems.join(" ")}`
            : found?.boards.length === 0 && t("projects:noBoards")
        }
        actions={
          <>
            <Button small aria-label={t("projects:newBoardNamed", { name })} onClick={() => onNewBoard(path)}>
              {t("projects:newBoard")}
            </Button>
            <Button
              small
              aria-label={isOpen ? t("projects:showNamed", { name }) : t("openNamed", { name })}
              onClick={() => onShow(path)}
            >
              {isOpen ? t("projects:show") : t("open")}
            </Button>
            {isOpen && (
              <Button small variant="ghost" aria-label={t("projects:closeNamed", { name })} onClick={() => onClose(path)}>
                {t("close")}
              </Button>
            )}
            <Button
              small
              variant="ghost"
              title={t("projects:removeHint")}
              aria-label={t("removeNamed", { name })}
              onClick={() => onRemove(path)}
            >
              {t("remove")}
            </Button>
          </>
        }
      >
        {found && found.boards.length > 0 && (
          <SummaryGrid aria-label={t("app:nav.boards")}>
            {found.boards.map((board) => cardOf(path, isOpen, board))}
          </SummaryGrid>
        )}
      </Entry>
    );
  };

  return (
    <main className="projects">
      <Panel
        title={t("projects:title")}
        subtitle={t("projects:subtitle")}
        actions={
          <Button
            variant="primary"
            onClick={async () => {
              const chosen = await chooseFolder();
              if (chosen) onAdd(chosen);
            }}
          >
            {t("projects:add")}
          </Button>
        }
      >
        {projects.length + closed.length === 0 ? (
          <p className="origin">{t("projects:empty")}</p>
        ) : (
          <EntryList>
            {projects.map((path) => entryOf(path, true))}
            {closed.map((path) => entryOf(path, false))}
          </EntryList>
        )}
      </Panel>
    </main>
  );
}

/** The boards of closed projects. Nobody works on them, so they are read only once. */
function useClosed(projects: string[]): Record<string, ProjectBoards> {
  const [known, setKnown] = useState<Record<string, ProjectBoards>>({});
  const list = projects.join("\n");
  useEffect(() => {
    let current = true;
    for (const path of list.split("\n").filter(Boolean)) {
      listBoards(path)
        .catch((reason): ProjectBoards => ({ boards: [], problems: [String(reason)] }))
        .then((next) => current && setKnown((known) => ({ ...known, [path]: next })));
    }
    return () => {
      current = false;
    };
  }, [list]);
  return known;
}
