// A hook: refuses an edit that adds a TODO or FIXME without an issue number, such as TODO(#12).
const fs = require("fs");

const { tool, arguments: call } = JSON.parse(fs.readFileSync(0, "utf8"));
const WITHOUT_NUMBER = /\b(?:TODO|FIXME)\b(?!\(#\d+\))/g;
const count = (text) => (typeof text === "string" ? (text.match(WITHOUT_NUMBER) ?? []).length : 0);

// What was there before may stay. `write_file` has the whole new content, so the old one is in the file.
let before = call.old_text;
if (tool === "write_file") {
  try {
    before = fs.readFileSync(call.path, "utf8");
  } catch {
    before = "";
  }
}
if (count(tool === "write_file" ? call.content : call.new_text) > count(before)) {
  console.log(JSON.stringify({ block: "a TODO needs the number of its issue, for example TODO(#12)" }));
}
// Nothing on standard output and exit code 0: all is well.
