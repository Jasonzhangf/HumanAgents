function isSafeLink(href) {
  try {
    const url = new URL(href, 'https://humanagent.invalid')
    return url.protocol === 'http:' || url.protocol === 'https:' || url.protocol === 'mailto:'
  } catch {
    return false
  }
}

function makeNode(tag, className, text) {
  const node = document.createElement(tag)
  if (className) node.className = className
  if (text !== undefined) node.textContent = text
  return node
}

function makeText(text) {
  return typeof document.createTextNode === 'function'
    ? document.createTextNode(text)
    : makeNode('span', undefined, text)
}

function renderInlineMarkdown(parent, source, prefix = 'iwc-md', interactiveLinks = true, depth = 0) {
  const text = String(source ?? '')
  if (depth > 4) {
    parent.append(makeText(text))
    return
  }
  const pattern = /(`[^`]+`|\*\*[^*]+\*\*|\*[^*]+\*|(?<![A-Za-z0-9_])_[^_\n]+_(?![A-Za-z0-9_])|\[[^\]]+\]\([^)]+\))/g
  let cursor = 0
  let match
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > cursor) parent.append(makeText(text.slice(cursor, match.index)))
    const token = match[0]
    if (token.startsWith('`')) {
      parent.append(makeNode('code', `${prefix}-code`, token.slice(1, -1)))
    } else if (token.startsWith('**')) {
      const strong = makeNode('strong')
      renderInlineMarkdown(strong, token.slice(2, -2), prefix, interactiveLinks, depth + 1)
      parent.append(strong)
    } else if (token.startsWith('*') || token.startsWith('_')) {
      const emphasis = makeNode('em')
      renderInlineMarkdown(emphasis, token.slice(1, -1), prefix, interactiveLinks, depth + 1)
      parent.append(emphasis)
    } else {
      const linkMatch = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(token)
      if (!linkMatch) {
        parent.append(makeText(token))
      } else {
        const label = linkMatch[1]
        const href = linkMatch[2]
        if (isSafeLink(href)) {
          if (interactiveLinks) {
            const link = makeNode('a', `${prefix}-link`, label)
            link.href = href
            link.target = '_blank'
            link.rel = 'noopener noreferrer'
            parent.append(link)
          } else {
            const span = makeNode('span', `${prefix}-link`, label)
            span.dataset.href = href
            parent.append(span)
          }
        } else {
          const unsafe = makeNode('span', `${prefix}-unsafe`, `${label} (${href})`)
          unsafe.title = '不安全的链接协议不会执行'
          parent.append(unsafe)
        }
      }
    }
    cursor = pattern.lastIndex
  }
  if (cursor < text.length) parent.append(makeText(text.slice(cursor)))
}

function parseListItem(line) {
  const unordered = /^(\s*)[-*+]\s+(.*)$/.exec(line)
  if (unordered) return { indent: unordered[1].length, ordered: false, content: unordered[2] }
  const ordered = /^(\s*)\d+\.\s+(.*)$/.exec(line)
  if (ordered) return { indent: ordered[1].length, ordered: true, content: ordered[2] }
  return null
}

function renderListBlock(lines, startIndex, baseIndent, ordered, prefix, interactiveLinks) {
  const list = makeNode(ordered ? 'ol' : 'ul', `${prefix}-list`)
  let index = startIndex
  let lastItem = null
  while (index < lines.length) {
    const parsed = parseListItem(lines[index])
    if (!parsed || parsed.indent < baseIndent) break
    if (parsed.indent > baseIndent) {
      if (!lastItem) break
      const nested = renderListBlock(lines, index, parsed.indent, parsed.ordered, prefix, interactiveLinks)
      lastItem.append(nested.node)
      index = nested.nextIndex
      continue
    }
    if (parsed.ordered !== ordered) break
    const listItem = makeNode('li')
    renderInlineMarkdown(listItem, parsed.content, prefix, interactiveLinks)
    list.append(listItem)
    lastItem = listItem
    index += 1
  }
  return { node: list, nextIndex: index }
}

function splitTableRow(line) {
  const trimmed = line.trim()
  if (!trimmed.includes('|')) return null
  const stripped = trimmed.replace(/^\|/, '').replace(/\|$/, '')
  const cells = []
  let current = ''
  for (let i = 0; i < stripped.length; i += 1) {
    if (stripped[i] === '\\' && stripped[i + 1] === '|') {
      current += '|'
      i += 1
    } else if (stripped[i] === '|') {
      cells.push(current.trim())
      current = ''
    } else {
      current += stripped[i]
    }
  }
  cells.push(current.trim())
  return cells
}

function parseTableAlignments(line, columnCount) {
  const raw = splitTableRow(line)
  if (!raw || raw.length !== columnCount || raw.length === 0) return null
  const alignments = []
  for (const cell of raw) {
    if (!/^:?-{3,}:?$/.test(cell)) return null
    if (cell.startsWith(':') && cell.endsWith(':')) alignments.push('center')
    else if (cell.endsWith(':')) alignments.push('right')
    else if (cell.startsWith(':')) alignments.push('left')
    else alignments.push('')
  }
  return alignments
}

function isTableAt(lines, index) {
  if (index + 1 >= lines.length) return false
  const headers = splitTableRow(lines[index])
  return Boolean(headers && parseTableAlignments(lines[index + 1], headers.length))
}

function isBlockStart(lines, index) {
  const line = lines[index]
  return /^\s*(#{1,6}\s|```|[-*+]\s+|\d+\.\s+|>\s?|---+\s*$|___+\s*$|\*\*\*+\s*$)/.test(line)
    || isTableAt(lines, index)
}

export function renderMarkdown(container, markdown, { prefix = 'iwc-md', interactiveLinks = true } = {}) {
  const nodes = []
  const lines = String(markdown ?? '').replace(/\r\n?/g, '\n').split('\n')
  let index = 0
  while (index < lines.length) {
    const line = lines[index]
    if (!line.trim()) {
      index += 1
      continue
    }
    const fence = /^\s*```([A-Za-z0-9_-]*)\s*$/.exec(line)
    if (fence) {
      const codeLines = []
      index += 1
      while (index < lines.length && !/^\s*```\s*$/.test(lines[index])) {
        codeLines.push(lines[index])
        index += 1
      }
      if (index < lines.length) index += 1
      const pre = makeNode('pre', `${prefix}-pre`)
      const code = makeNode('code', `${prefix}-code-block`, codeLines.join('\n'))
      if (fence[1]) code.dataset.language = fence[1]
      pre.append(code)
      nodes.push(pre)
      continue
    }
    if (/^\s*(?:---+|___+|\*\*\*+)\s*$/.test(line)) {
      nodes.push(makeNode('hr', `${prefix}-hr`))
      index += 1
      continue
    }
    const heading = /^\s*(#{1,6})\s+(.*)$/.exec(line)
    if (heading) {
      const tag = `h${Math.min(heading[1].length + 2, 6)}`
      const node = makeNode(tag, `${prefix}-heading`)
      renderInlineMarkdown(node, heading[2], prefix, interactiveLinks)
      nodes.push(node)
      index += 1
      continue
    }
    if (isTableAt(lines, index)) {
      const headers = splitTableRow(lines[index])
      const alignments = parseTableAlignments(lines[index + 1], headers.length)
      const table = makeNode('table', `${prefix}-table`)
      const thead = makeNode('thead')
      const headRow = makeNode('tr')
      headers.forEach((cellText, col) => {
        const th = makeNode('th')
        if (alignments[col] && th.style) th.style.textAlign = alignments[col]
        renderInlineMarkdown(th, cellText, prefix, interactiveLinks)
        headRow.append(th)
      })
      thead.append(headRow)
      table.append(thead)
      index += 2
      const tbody = makeNode('tbody')
      while (index < lines.length && lines[index].trim() && !isBlockStart(lines, index)) {
        const rowCells = splitTableRow(lines[index])
        if (!rowCells) break
        const tr = makeNode('tr')
        for (let col = 0; col < headers.length; col += 1) {
          const td = makeNode('td')
          if (alignments[col] && td.style) td.style.textAlign = alignments[col]
          renderInlineMarkdown(td, rowCells[col] ?? '', prefix, interactiveLinks)
          tr.append(td)
        }
        tbody.append(tr)
        index += 1
      }
      if (tbody.children.length > 0) table.append(tbody)
      nodes.push(table)
      continue
    }
    const blockquote = /^\s*>\s?(.*)$/.exec(line)
    if (blockquote) {
      const quoteLines = []
      while (index < lines.length) {
        const quoted = /^\s*>\s?(.*)$/.exec(lines[index])
        if (!quoted) break
        quoteLines.push(quoted[1])
        index += 1
      }
      const node = makeNode('blockquote', `${prefix}-blockquote`)
      renderInlineMarkdown(node, quoteLines.join('\n'), prefix, interactiveLinks)
      nodes.push(node)
      continue
    }
    const listItem = parseListItem(line)
    if (listItem) {
      const rendered = renderListBlock(lines, index, listItem.indent, listItem.ordered, prefix, interactiveLinks)
      nodes.push(rendered.node)
      index = rendered.nextIndex
      continue
    }
    const paragraphLines = [line.trim()]
    index += 1
    while (index < lines.length && lines[index].trim() && !isBlockStart(lines, index)) {
      paragraphLines.push(lines[index].trim())
      index += 1
    }
    const paragraph = makeNode('p', `${prefix}-paragraph`)
    renderInlineMarkdown(paragraph, paragraphLines.join('\n'), prefix, interactiveLinks)
    nodes.push(paragraph)
  }
  if (typeof container.replaceChildren === 'function') container.replaceChildren(...nodes)
  else {
    while (container.firstChild) container.firstChild.remove()
    container.append(...nodes)
  }
}
