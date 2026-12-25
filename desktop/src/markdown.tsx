// Text of a model with its formatting. It is untrusted: react-markdown drops raw
// HTML, links open in the browser, and images are not loaded, because their address
// could carry data.
import type { MouseEvent } from "react";
import ReactMarkdown, { type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { openLink } from "./api";
import { t } from "./i18n";

const plugins = [remarkGfm];

const components: Components = {
  a: ({ href, children }) => {
    const open = (event: MouseEvent) => {
      event.preventDefault();
      if (href && /^https?:/i.test(href)) void openLink(href);
    };
    return (
      <a href={href} title={href} onClick={open} onAuxClick={open}>
        {children}
      </a>
    );
  },
  img: ({ alt, src }) => <span className="origin">{t("chat:image", { name: alt || String(src ?? "") })}</span>,
};

export const Markdown = ({ text }: { text: string }) => (
  <ReactMarkdown remarkPlugins={plugins} components={components}>
    {text}
  </ReactMarkdown>
);
