// A tiny element tree standing in for the DOM in unit tests (no jsdom: it would be a new dependency). It supports only
// what the activity map uses: createElementNS, setAttribute/getAttribute, appendChild/append, textContent.
'use strict';

class Element {
  constructor(ns, tag) {
    this.namespaceURI = ns;
    this.tagName = tag;
    this.attrs = new Map();
    this.children = [];
    this._text = '';
  }

  setAttribute(name, value) {
    this.attrs.set(String(name), String(value));
  }

  getAttribute(name) {
    return this.attrs.has(name) ? this.attrs.get(name) : null;
  }

  hasAttribute(name) {
    return this.attrs.has(name);
  }

  appendChild(child) {
    this.children.push(child);
    return child;
  }

  append(...nodes) {
    for (const n of nodes) this.children.push(typeof n === 'string' ? Object.assign(new Element(null, '#text'), { _text: n }) : n);
  }

  set textContent(v) {
    this._text = String(v);
    this.children = [];
  }

  // As in a browser: the concatenated text of the element and everything below it.
  get textContent() {
    return this._text + this.children.map((c) => c.textContent).join('');
  }
}

function createDocument() {
  return { createElementNS: (ns, tag) => new Element(ns, tag) };
}

// Depth-first, parent before children.
function* walk(el) {
  yield el;
  for (const c of el.children) yield* walk(c);
}

function find(el, pred) {
  const out = [];
  for (const e of walk(el)) if (pred(e)) out.push(e);
  return out;
}

module.exports = { Element, createDocument, walk, find };
