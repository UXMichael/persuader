// Replaces secrets in the result of a tool.
const fs = require("fs");

const HIDDEN = "[redacted]";
const TOKENS = [
  /-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z ]*PRIVATE KEY-----|$)/g,
  /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, // AWS
  /\bgh[pousr]_[A-Za-z0-9]{36,}\b/g, // GitHub
  /\bgithub_pat_[A-Za-z0-9_]{50,}\b/g,
  /\bglpat-[A-Za-z0-9_-]{20,}/g, // GitLab
  /\bxox[abeoprs]-[A-Za-z0-9-]{10,}/g, // Slack
  /\bAIza[0-9A-Za-z_-]{35}/g, // Google
  /\bnpm_[A-Za-z0-9]{36}\b/g,
  /\b[rs]k_(?:live|test)_[A-Za-z0-9]{16,}\b/g, // Stripe
  /\bsk-[A-Za-z0-9_-]{20,}/g, // OpenAI, Anthropic
  /\beyJ[A-Za-z0-9_-]{8,}\.eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]+/g, // JSON web token
];
// NAME=value as in .env files. The name has to be in capitals: in code,
// `password = read()` is no secret.
const VARIABLE =
  /^(.*?\b[A-Z0-9_]*(?:SECRET|TOKEN|PASSWORD|PASSWD|API_?KEY|PRIVATE_KEY|ACCESS_KEY)[A-Z0-9_]*[ \t]*=[ \t]*)(?!\$)("[^"\r\n]+"|'[^'\r\n]+'|[^\s"'#]+)/gm;
const IN_ADDRESS = /\b([a-z][a-z0-9+.-]*:\/\/[^\s:/@]*:)[^\s@/]+(?=@)/gi;

const { result } = JSON.parse(fs.readFileSync(0, "utf8"));
let text = result;
for (const token of TOKENS) text = text.replace(token, HIDDEN);
text = text.replace(VARIABLE, `$1${HIDDEN}`).replace(IN_ADDRESS, `$1${HIDDEN}`);
if (text !== result) process.stdout.write(JSON.stringify({ result: text }));
