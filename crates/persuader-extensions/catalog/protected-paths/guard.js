// Blocks edits of protected files. A pattern without `/` matches a file or folder
// anywhere, one with `/` starts at the project folder. `*` stands for any characters
// in a name, `**` also for folders. What is in a protected folder is protected, too.
const fs = require("fs");
const path = require("path");

const LIST = "protected-paths.txt";
const DEFAULTS = [".git", ".env", ".env.*", "*.pem", "*.key", "id_rsa", "id_ed25519", `.persuader/${LIST}`];
const TEMPLATES = [".env.example", ".env.sample", ".env.template"];

function patternsIn(file) {
  let text;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (error) {
    if (error.code === "ENOENT") return [];
    throw error;
  }
  return text
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line !== "" && !line.startsWith("#"));
}

// Upper and lower case are the same file on Windows and macOS.
function matcher(pattern) {
  const whole = pattern.replace(/\\/g, "/").replace(/\/+$/, "");
  const clean = whole.replace(/^\.?\//, "");
  const source = clean
    .split(/(\*\*\/|\*\*|\*)/)
    .map((part) => {
      if (part === "**/") return "(?:.*/)?";
      if (part === "**") return ".*";
      if (part === "*") return "[^/]*";
      return part.replace(/[.+?^${}()|[\]\\]/g, "\\$&");
    })
    .join("");
  const anywhere = whole.includes("/") ? "" : "(?:.*/)?";
  return new RegExp(`^${anywhere}${source}(?:/.*)?$`, "i");
}

// Where a path leads to; its last parts may not exist yet.
function real(target) {
  try {
    return fs.realpathSync(target);
  } catch {
    const parent = path.dirname(target);
    return parent === target ? target : path.join(real(parent), path.basename(target));
  }
}

const input = JSON.parse(fs.readFileSync(0, "utf8"));
const root = input.project_dir;
const name = input.arguments.path;
if (typeof name === "string") {
  const target = path.resolve(root, name);
  const places = [path.relative(root, target), path.relative(real(root), real(target))].map((place) =>
    place.split(path.sep).join("/"),
  );
  const data = process.env.PERSUADER_EXTENSION_DATA;
  const own = [path.join(root, ".persuader", LIST), ...(data ? [path.join(data, LIST)] : [])].flatMap(patternsIn);
  const template = places.every((place) => TEMPLATES.includes(path.posix.basename(place).toLowerCase()));
  const patterns = [...DEFAULTS.filter((pattern) => !(template && pattern === ".env.*")), ...own];
  const hit = patterns.find((pattern) => places.some((place) => matcher(pattern).test(place)));
  if (hit) {
    console.log(JSON.stringify({ block: `${name} is protected (${hit}); only the user changes it` }));
  }
}
