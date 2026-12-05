import type { JSX } from 'react';

import { parseInline, parseMarkdown, type MdBlock } from '../markdown';
import './markdown.css';

/** Строчная разметка элементами React — текст агента никогда не становится HTML. */
function Inline({ text }: { readonly text: string }): JSX.Element {
  return (
    <>
      {parseInline(text).map((span, index) => {
        switch (span.kind) {
          case 'code':
            return <code key={index}>{span.text}</code>;
          case 'strong':
            return <strong key={index}>{span.text}</strong>;
          case 'em':
            return <em key={index}>{span.text}</em>;
          case 'link':
            return (
              <a key={index} href={span.href} target="_blank" rel="noopener noreferrer">
                {span.text}
              </a>
            );
          case 'text':
            return <span key={index}>{span.text}</span>;
        }
      })}
    </>
  );
}

function Block({ block }: { readonly block: MdBlock }): JSX.Element {
  switch (block.kind) {
    case 'heading': {
      const Tag = block.level === 1 ? 'h4' : block.level === 2 ? 'h5' : 'h6';
      return (
        <Tag>
          <Inline text={block.text} />
        </Tag>
      );
    }
    case 'paragraph':
      return (
        <p>
          <Inline text={block.text} />
        </p>
      );
    case 'list': {
      const items = block.items.map((item, index) => (
        <li key={index}>
          <Inline text={item} />
        </li>
      ));
      return block.ordered ? <ol>{items}</ol> : <ul>{items}</ul>;
    }
    case 'quote':
      return (
        <blockquote>
          <Inline text={block.text} />
        </blockquote>
      );
    case 'code':
      return (
        <pre className="md-code" tabIndex={0}>
          <code>{block.text}</code>
        </pre>
      );
    case 'rule':
      return <hr />;
    case 'table':
      return (
        <div className="md-table" tabIndex={0}>
          <table>
            <thead>
              <tr>
                {block.head.map((cell, column) => (
                  <th key={column} style={block.align[column] === undefined ? undefined : { textAlign: block.align[column] }}>
                    <Inline text={cell} />
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {block.rows.map((row, index) => (
                <tr key={index}>
                  {row.map((cell, column) => (
                    <td key={column} style={block.align[column] === undefined ? undefined : { textAlign: block.align[column] }}>
                      <Inline text={cell} />
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
  }
}

/** Текст реплики агента, размеченный Markdown. */
export function Markdown({ text, className }: { readonly text: string; readonly className?: string }): JSX.Element {
  return (
    <div className={className === undefined ? 'md' : `md ${className}`}>
      {parseMarkdown(text).map((block, index) => (
        <Block key={index} block={block} />
      ))}
    </div>
  );
}
