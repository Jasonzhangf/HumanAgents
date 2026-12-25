import { Fragment, type ReactNode } from 'react';

type Block =
  | { type: 'code'; lang: string; text: string }
  | { type: 'heading'; level: number; text: string }
  | { type: 'list'; ordered: boolean; items: Array<{ indent: number; text: string }> }
  | { type: 'quote'; lines: string[] }
  | { type: 'table'; header: string[]; rows: string[][] }
  | { type: 'hr' }
  | { type: 'paragraph'; lines: string[] };

function splitTableCells(line: string): string[] {
  let trimmed = line.trim();
  if (trimmed.startsWith('|')) trimmed = trimmed.slice(1);
  if (trimmed.endsWith('|')) trimmed = trimmed.slice(0, -1);
  return trimmed.split('|').map((cell) => cell.trim());
}

const TABLE_SEPARATOR = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/;

function parseBlocks(source: string): Block[] {
  const lines = source.replace(/\r\n/g, '\n').split('\n');
  const blocks: Block[] = [];
  let i = 0;
  const listRe = /^(\s*)([-*+]|\d+\.)\s+(.*)$/;

  while (i < lines.length) {
    const line = lines[i] ?? '';
    const trimmed = line.trim();

    if (trimmed === '') {
      i += 1;
      continue;
    }
    if (trimmed.startsWith('```')) {
      const lang = trimmed.slice(3).trim();
      const body: string[] = [];
      i += 1;
      while (i < lines.length && !(lines[i] ?? '').trim().startsWith('```')) {
        body.push(lines[i] ?? '');
        i += 1;
      }
      i += 1;
      blocks.push({ type: 'code', lang, text: body.join('\n') });
      continue;
    }
    const heading = /^(#{1,4})\s+(.*)$/.exec(trimmed);
    if (heading) {
      blocks.push({ type: 'heading', level: heading[1]?.length ?? 1, text: heading[2] ?? '' });
      i += 1;
      continue;
    }
    if (/^(-{3,}|\*{3,}|_{3,})$/.test(trimmed)) {
      blocks.push({ type: 'hr' });
      i += 1;
      continue;
    }
    const next = lines[i + 1] ?? '';
    if (trimmed.includes('|') && TABLE_SEPARATOR.test(next)) {
      const header = splitTableCells(line);
      const rows: string[][] = [];
      i += 2;
      while (i < lines.length) {
        const row = lines[i] ?? '';
        if (row.trim() === '' || !row.includes('|')) break;
        rows.push(splitTableCells(row));
        i += 1;
      }
      blocks.push({ type: 'table', header, rows });
      continue;
    }
    const listMatch = listRe.exec(line);
    if (listMatch) {
      const ordered = /\d+\./.test(listMatch[2] ?? '');
      const items: Array<{ indent: number; text: string }> = [];
      while (i < lines.length) {
        const itemMatch = listRe.exec(lines[i] ?? '');
        if (!itemMatch) break;
        items.push({ indent: Math.floor((itemMatch[1]?.length ?? 0) / 2), text: itemMatch[3] ?? '' });
        i += 1;
      }
      blocks.push({ type: 'list', ordered, items });
      continue;
    }
    if (trimmed.startsWith('>')) {
      const quoteLines: string[] = [];
      while (i < lines.length) {
        const q = (lines[i] ?? '').trimStart();
        if (!q.startsWith('>')) break;
        quoteLines.push(q.replace(/^>\s?/, ''));
        i += 1;
      }
      blocks.push({ type: 'quote', lines: quoteLines });
      continue;
    }

    const paragraphLines: string[] = [];
    while (i < lines.length) {
      const current = lines[i] ?? '';
      const t = current.trim();
      if (t === '' || t.startsWith('```') || /^#{1,4}\s/.test(t) || listRe.test(current) || t.startsWith('>')) break;
      if (/^(-{3,}|\*{3,}|_{3,})$/.test(t)) break;
      const following = lines[i + 1] ?? '';
      if (t.includes('|') && TABLE_SEPARATOR.test(following)) break;
      paragraphLines.push(current);
      i += 1;
    }
    if (paragraphLines.length > 0) blocks.push({ type: 'paragraph', lines: paragraphLines });
    else i += 1;
  }
  return blocks;
}

const INLINE_PATTERN =
  /(`[^`\n]+`)|(\*\*[^*\n]+\*\*)|(~~[^~\n]+~~)|(\*[^*\s][^*\n]*\*)|(\[[^\]\n]+\]\((https?:\/\/[^)\s]+)\))|(https?:\/\/[^\s<>()]+)/g;

function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let cursor = 0;
  let index = 0;
  for (const match of text.matchAll(INLINE_PATTERN)) {
    const start = match.index ?? 0;
    if (start > cursor) nodes.push(text.slice(cursor, start));
    const token = match[0];
    const key = `${keyPrefix}-i${index++}`;
    if (token.startsWith('`')) {
      nodes.push(<code key={key}>{token.slice(1, -1)}</code>);
    } else if (token.startsWith('**')) {
      nodes.push(<strong key={key}>{token.slice(2, -2)}</strong>);
    } else if (token.startsWith('~~')) {
      nodes.push(<del key={key}>{token.slice(2, -2)}</del>);
    } else if (token.startsWith('*')) {
      nodes.push(<em key={key}>{token.slice(1, -1)}</em>);
    } else if (token.startsWith('[')) {
      const label = token.slice(1, token.indexOf(']'));
      const href = match[6] ?? '';
      nodes.push(
        <a key={key} href={href} target="_blank" rel="noreferrer noopener">
          {label}
        </a>,
      );
    } else {
      nodes.push(
        <a key={key} href={token} target="_blank" rel="noreferrer noopener">
          {token}
        </a>,
      );
    }
    cursor = start + token.length;
  }
  if (cursor < text.length) nodes.push(text.slice(cursor));
  return nodes;
}

function renderLines(lines: string[], keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  lines.forEach((line, idx) => {
    if (idx > 0) nodes.push(<br key={`${keyPrefix}-br${idx}`} />);
    nodes.push(<Fragment key={`${keyPrefix}-l${idx}`}>{renderInline(line, `${keyPrefix}-l${idx}`)}</Fragment>);
  });
  return nodes;
}

export function Markdown({ text, className }: { text: string; className?: string }) {
  const blocks = parseBlocks(text ?? '');
  return (
    <div className={`markdown ${className ?? ''}`}>
      {blocks.map((block, bi) => {
        const key = `b${bi}`;
        switch (block.type) {
          case 'code':
            return (
              <pre key={key} data-lang={block.lang || undefined}>
                <code>{block.text}</code>
              </pre>
            );
          case 'heading': {
            const level = Math.min(4, Math.max(1, block.level));
            const Tag = (`h${level}` as 'h1' | 'h2' | 'h3' | 'h4');
            return <Tag key={key}>{renderInline(block.text, key)}</Tag>;
          }
          case 'hr':
            return <hr key={key} />;
          case 'quote':
            return <blockquote key={key}>{renderLines(block.lines, key)}</blockquote>;
          case 'list': {
            const Tag = block.ordered ? 'ol' : 'ul';
            return (
              <Tag key={key}>
                {block.items.map((item, ii) => (
                  <li key={`${key}-${ii}`} style={item.indent > 0 ? { marginLeft: item.indent * 14 } : undefined}>
                    {renderInline(item.text, `${key}-${ii}`)}
                  </li>
                ))}
              </Tag>
            );
          }
          case 'table':
            return (
              <table key={key}>
                <thead>
                  <tr>
                    {block.header.map((cell, ci) => (
                      <th key={`${key}-h${ci}`}>{renderInline(cell, `${key}-h${ci}`)}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {block.rows.map((row, ri) => (
                    <tr key={`${key}-r${ri}`}>
                      {row.map((cell, ci) => (
                        <td key={`${key}-r${ri}-c${ci}`}>{renderInline(cell, `${key}-r${ri}-c${ci}`)}</td>
                      ))}
                    </tr>
                  ))}
                </tbody>
              </table>
            );
          case 'paragraph':
          default:
            return <p key={key}>{renderLines(block.lines, key)}</p>;
        }
      })}
    </div>
  );
}
