#!/usr/bin/env node
// Generates docs/ui/v2/styles.css from the single semantic token table.
// Usage: node scripts/generate-ui-semantic-css.mjs [--check]
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join, resolve } from 'node:path';

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), '..');
export const TABLE_PATH = join(ROOT, 'crates/ha-ui/tokens/ui-semantic-table.json');
export const BASE_PATH = join(ROOT, 'crates/ha-ui/tokens/ui-v2.styles.base.css');
export const OUTPUT_PATH = join(ROOT, 'docs/ui/v2/styles.css');

const FORBIDDEN_KEY_RE = /^(bg|surface|surface-raised|edge|edge-strong|text|text-muted|accent|overlay|focus|status-(success|warning|danger|info|waiting|neutral|done)|code-(keyword|string|comment|number|type|punctuation))$/;

export function loadTable() {
  return JSON.parse(readFileSync(TABLE_PATH, 'utf8'));
}

export function tokenKeys(table) {
  return [...table.roleTokens, ...table.codeSyntaxTokens];
}

export function validateTable(table) {
  const keys = tokenKeys(table);
  if (!keys.length) throw new Error('semantic table has no tokens');
  if (new Set(keys).size !== keys.length) throw new Error('semantic table has duplicate tokens');
  for (const k of keys) {
    if (!FORBIDDEN_KEY_RE.test(k)) throw new Error(`token outside basic role/code-syntax set: ${k}`);
  }
  const themes = Object.keys(table.themes || {});
  if (themes.sort().join(',') !== 'dark,light') throw new Error(`themes must be dark and light, got ${themes.join(',')}`);
  for (const theme of themes) {
    const t = table.themes[theme];
    const rowKeys = Object.keys(t);
    for (const k of keys) {
      if (!(k in t)) throw new Error(`theme ${theme} missing token ${k}`);
      if (typeof t[k] !== 'string' || !t[k].trim()) throw new Error(`theme ${theme} token ${k} is empty`);
    }
    for (const k of rowKeys) {
      if (!keys.includes(k)) throw new Error(`theme ${theme} defines non-table token ${k}`);
    }
  }
  const roleSet = new Set(table.roleTokens);
  for (const [state, tok] of Object.entries(table.stateColors || {})) {
    if (!roleSet.has(tok)) throw new Error(`stateColors.${state} -> ${tok} is not a role token`);
  }
  return table;
}

export function renderSemanticCss(table) {
  validateTable(table);
  const keys = tokenKeys(table);
  const lines = [];
  lines.push('/* @generated:ui-semantic-tokens — source crates/ha-ui/tokens/ui-semantic-table.json; do not edit by hand */');
  lines.push(`${':root'},html[${table.themeAttribute}="${table.defaultTheme}"]{color-scheme:${table.defaultTheme};${keys.map((k) => `--${k}:${table.themes[table.defaultTheme][k]}`).join(';')}}`);
  const otherThemes = Object.keys(table.themes).filter((t) => t !== table.defaultTheme);
  for (const theme of otherThemes) {
    lines.push(`html[${table.themeAttribute}="${theme}"]{color-scheme:${theme};${keys.map((k) => `--${k}:${table.themes[theme][k]}`).join(';')}}`);
  }
  lines.push('/* @generated:ui-semantic-states — state -> color owner from the same table */');
  for (const [state, tok] of Object.entries(table.stateColors)) {
    lines.push(`[data-state="${state}"]{--state-color:var(--${tok});--state-soft:color-mix(in srgb,var(--${tok}) 14%,transparent)}`);
  }
  lines.push('.state-dot{background:var(--state-color,var(--status-neutral))}');
  lines.push('/* @generated:ui-code-syntax */');
  for (const k of table.codeSyntaxTokens) {
    const cls = k.replace(/^code-/, '');
    lines.push(`.tok-${cls}{color:var(--${k})}`);
  }
  lines.push('/* @generated:ui-semantic-tokens:end */');
  return lines.join('\n') + '\n';
}

export function renderStyles(table = loadTable()) {
  const base = readFileSync(BASE_PATH, 'utf8');
  return renderSemanticCss(table) + base;
}

export function checkStyles(table = loadTable()) {
  if (!existsSync(OUTPUT_PATH)) return false;
  return readFileSync(OUTPUT_PATH, 'utf8') === renderStyles(table);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const table = loadTable();
  validateTable(table);
  const out = renderStyles(table);
  if (process.argv.includes('--check')) {
    const ok = checkStyles(table);
    if (!ok) {
      console.error('docs/ui/v2/styles.css is out of sync with crates/ha-ui/tokens/ui-semantic-table.json');
      process.exit(1);
    }
    console.log('ui semantic css ok');
  } else {
    writeFileSync(OUTPUT_PATH, out);
    console.log(`wrote ${OUTPUT_PATH} (${out.length} bytes)`);
  }
}
