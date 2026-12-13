// Build DOM nodes only. Raw HTML, images and other embedded content stay text.
const inlineToken = /`[^`\n]+`|!?\[[^\[\]\n]+\]\([^\s()]+\)|\*\*[^*\n]+\*\*|__[^_\n]+__|\*[^*\n]+\*|(?<![\w])_[^_\n]+_(?![\w])/g;
const listItem = /^\s*(?:(\d+)[.)]|[-+*])\s+(.+)$/;
const heading = /^(#{1,6})\s+(.+)$/;
const fence = /^(\x60{3,}|~{3,})[^`~]*$/;

function linkFor(token) {
  const end = token.indexOf("](");
  const label = token.slice(1, end);
  try {
    const url = new URL(token.slice(end + 2, -1));
    if (url.protocol === "https:" || url.protocol === "http:") {
      const link = document.createElement("a");
      link.href = url.href;
      link.target = "_blank";
      link.rel = "noopener noreferrer";
      link.textContent = label;
      return link;
    }
  } catch {
    // Invalid and relative URLs are rendered without a link.
  }
  return document.createTextNode(label);
}

function appendInline(parent, text) {
  let end = 0;
  for (const match of text.matchAll(inlineToken)) {
    const [token] = match;
    parent.append(text.slice(end, match.index));
    end = match.index + token.length;
    if (token.startsWith("[")) {
      parent.append(linkFor(token));
    } else if (token.startsWith("!")) {
      parent.append(token);
    } else {
      const code = token.startsWith("\x60");
      const strong = token.startsWith("**") || token.startsWith("__");
      const node = document.createElement(code ? "code" : strong ? "strong" : "em");
      const delimiter = strong ? 2 : 1;
      node.textContent = token.slice(delimiter, -delimiter);
      parent.append(node);
    }
  }
  parent.append(text.slice(end));
}

export function markdown(text) {
  const fragment = document.createDocumentFragment();
  const lines = text.split(/\r?\n/);
  let paragraph = null;
  let list = null;

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const item = line.match(listItem);
    if (item) {
      paragraph = null;
      const tag = item[1] ? "ol" : "ul";
      if (list?.localName !== tag) {
        list = document.createElement(tag);
        if (item[1]) list.start = Number(item[1]);
        fragment.append(list);
      }
      const li = document.createElement("li");
      appendInline(li, item[2]);
      list.append(li);
      continue;
    }

    list = null;
    const opening = line.match(fence);
    const title = line.match(heading);
    if (opening) {
      paragraph = null;
      const marker = opening[1];
      const code = document.createElement("code");
      const pre = document.createElement("pre");
      const source = [];
      while (++index < lines.length) {
        const closing = lines[index].trim();
        if (closing.startsWith(marker) && [...closing].every((char) => char === marker[0])) break;
        source.push(lines[index]);
      }
      code.textContent = source.join("\n");
      pre.append(code);
      fragment.append(pre);
    } else if (title) {
      paragraph = null;
      const node = document.createElement("h" + Math.max(2, title[1].length));
      appendInline(node, title[2]);
      fragment.append(node);
    } else if (!line.trim()) {
      paragraph = null;
    } else {
      if (!paragraph) {
        paragraph = document.createElement("p");
        fragment.append(paragraph);
      } else {
        paragraph.append(document.createElement("br"));
      }
      appendInline(paragraph, line);
    }
  }
  return fragment;
}
