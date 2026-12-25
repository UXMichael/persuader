// The texts of the app in German. The type demands every key of the English ones.
import type en from "../en";
import agent from "./agent.json";
import app from "./app.json";
import boards from "./boards.json";
import chat from "./chat.json";
import common from "./common.json";
import components from "./components.json";
import dialogs from "./dialogs.json";
import extensions from "./extensions.json";
import knowledge from "./knowledge.json";
import models from "./models.json";
import pages from "./pages.json";
import projects from "./projects.json";
import settings from "./settings.json";
import setup from "./setup.json";
import sidebar from "./sidebar.json";
import tasks from "./tasks.json";
import team from "./team.json";
import usage from "./usage.json";
import validation from "./validation.json";

export default {
  agent,
  app,
  boards,
  chat,
  common,
  components,
  dialogs,
  extensions,
  knowledge,
  models,
  pages,
  projects,
  settings,
  setup,
  sidebar,
  tasks,
  team,
  usage,
  validation,
} satisfies typeof en;
