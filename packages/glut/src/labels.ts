import { createContext, useContext } from "react";
import type { DiffLabels } from "./components/Diff.tsx";
import type { DrawerLabels } from "./components/Drawer.tsx";
import type { ErrorSummaryLabels } from "./components/ErrorSummary.tsx";
import type { KanbanBoardLabels } from "./components/KanbanBoard.tsx";
import type { SideNavLabels } from "./components/Navigation.tsx";
import type { SidePanelLabels } from "./components/SidePanel.tsx";
import type { ThinkingLabels } from "./components/Thinking.tsx";
import type { TodoListLabels } from "./components/TodoList.tsx";
import type { TypeaheadLabels } from "./components/Typeahead.tsx";

/** The texts that components bring themselves, by component. */
export interface Labels {
  diff: DiffLabels;
  drawer: DrawerLabels;
  errorSummary: ErrorSummaryLabels;
  kanbanBoard: KanbanBoardLabels;
  sideNav: SideNavLabels;
  sidePanel: SidePanelLabels;
  thinking: ThinkingLabels;
  todoList: TodoListLabels;
  typeahead: TypeaheadLabels;
}

/** What is left out stays English. */
export type TranslatedLabels = { [Name in keyof Labels]?: Partial<Labels[Name]> };

const Context = createContext<TranslatedLabels>({});

/** Sets the texts of all components inside, for an application in another language. */
export const LabelsProvider = Context.Provider;

/** The texts of a component: its own property wins over the provider, that over English. */
export function useLabels<Name extends keyof Labels>(
  name: Name,
  english: Labels[Name],
  own?: Partial<Labels[Name]>,
): Labels[Name] {
  return { ...english, ...useContext(Context)[name], ...own };
}
