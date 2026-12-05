import { useEffect, useRef, useState, type JSX, type KeyboardEvent } from 'react';

import { Dialog, DialogContent, DialogDescription, DialogTitle, Icon } from '@burnex/ui';
import type { EvidenceItem } from '../api';
import { fmtBytes } from '../format';
import {
  VIEWPORTS,
  diffSummary,
  evidenceCaption,
  evidenceProblem,
  evidenceView,
  fitScale,
  rawFileUrl,
  safeLinkUrl,
  type ViewportId,
} from '../gate';
import { Markdown } from './Markdown';
import './gateEvidence.css';

/**
 * Материалы ожидания решения (`decision.show`) — над исходами карточки:
 * человек сначала видит, что одобряет, и только потом выбирает. Картинки —
 * галереей с увеличением, HTML — живым предпросмотром в изолированном фрейме
 * с размерами телефона, планшета и экрана, документ — разметкой на месте,
 * сводка изменений — свёрнутой. Длинное свёрнуто с «Show all»: материал
 * помогает решить, а не заслоняет вопрос.
 *
 * Файлы берутся маршрутом `GET /api/run/raw` — копиями из каталога прогона,
 * снятыми в момент открытия ожидания.
 */

/** Сколько картинок видно до «Show all». */
const IMAGES_COLLAPSED = 6;
/** Документ длиннее стольких строк или символов — свёрнут до высоты блока. */
const DOCUMENT_COLLAPSED_LINES = 12;
const DOCUMENT_COLLAPSED_CHARS = 700;
/** Предел высоты предпросмотра HTML. */
const PREVIEW_MAX_HEIGHT = 480;
/** Ширина места под предпросмотр, пока она не измерена (статический рендер). */
const PREVIEW_FALLBACK_WIDTH = 640;
/** Отступы сцены предпросмотра по бокам, px (`.gate-preview-stage`). */
const STAGE_PADDING = 20;

export interface GateEvidenceProps {
  /** Адрес прогона `<проект>/<прогон>`. */
  readonly address: string;
  readonly evidence: readonly EvidenceItem[] | undefined;
}

export function GateEvidence({ address, evidence }: GateEvidenceProps): JSX.Element | null {
  const view = evidenceView(evidence);
  const empty =
    view.images.length + view.pages.length + view.documents.length + view.diffs.length + view.links.length + view.missing.length ===
    0;
  if (empty) return null;

  return (
    <section className="gate-evidence" aria-label="Evidence">
      {view.images.length === 0 ? null : <Gallery address={address} images={view.images} />}
      {view.pages.map((item) => (
        <HtmlPreview key={item.path} src={rawFileUrl(address, item.path ?? '')} caption={evidenceCaption(item)} />
      ))}
      {view.documents.map((item) => (
        <DocumentView key={item.path} address={address} item={item} />
      ))}
      {view.diffs.map((item) => (
        <DiffView key={item.path} address={address} item={item} />
      ))}
      {view.links.length === 0 ? null : (
        <div className="gate-links">
          {view.links.map((item, index) => {
            const href = safeLinkUrl(item.url);
            return href === undefined ? (
              <span key={index} className="small dim">
                {evidenceCaption(item)}
              </span>
            ) : (
              <a key={index} className="sc-button sc-button--secondary sc-button--sm gate-link" href={href} target="_blank" rel="noopener noreferrer">
                <Icon name="external-link" size={14} />
                {item.title ?? item.url}
              </a>
            );
          })}
        </div>
      )}
      {view.missing.length === 0 ? null : (
        <ul className="gate-missing small">
          {view.missing.map((item, index) => (
            <li key={index}>
              <span className="mono">{item.name ?? item.title ?? item.kind}</span> — {evidenceProblem(item)}
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

function Gallery({ address, images }: { readonly address: string; readonly images: readonly EvidenceItem[] }): JSX.Element {
  const [expanded, setExpanded] = useState(false);
  const [open, setOpen] = useState<number | undefined>(undefined);
  const shown = expanded ? images : images.slice(0, IMAGES_COLLAPSED);
  const hidden = images.length - shown.length;
  const current = open === undefined ? undefined : images[open];

  const step = (delta: number): void => {
    setOpen((index) => (index === undefined ? index : (index + delta + images.length) % images.length));
  };
  const onKey = (event: KeyboardEvent<HTMLDivElement>): void => {
    if (event.key === 'ArrowRight') step(1);
    else if (event.key === 'ArrowLeft') step(-1);
    else return;
    event.preventDefault();
  };

  return (
    <div className="gate-gallery-block">
      <ul className="gate-gallery">
        {shown.map((item, index) => (
          <li key={item.path}>
            <button type="button" className="gate-thumb" onClick={() => setOpen(index)} aria-label={`Open ${evidenceCaption(item)}`}>
              <img src={rawFileUrl(address, item.path ?? '')} alt="" loading="lazy" />
            </button>
            <span className="gate-thumb-caption small" title={item.name}>
              {item.title ?? fileName(item.name) ?? evidenceCaption(item)}
            </span>
          </li>
        ))}
      </ul>
      {hidden > 0 || expanded ? (
        <button type="button" className="gate-more" onClick={() => setExpanded(!expanded)}>
          {expanded ? 'Show fewer' : `Show all ${images.length} images`}
        </button>
      ) : null}

      <Dialog open={current !== undefined} onOpenChange={(next) => (next ? undefined : setOpen(undefined))}>
        {current === undefined || open === undefined ? null : (
          <DialogContent className="gate-lightbox" onKeyDown={onKey}>
            <DialogTitle className="gate-lightbox-title">{evidenceCaption(current)}</DialogTitle>
            <DialogDescription className="gate-lightbox-meta small">
              {open + 1} of {images.length}
              {current.bytes === undefined ? '' : ` · ${fmtBytes(current.bytes)}`}
              {images.length > 1 ? ' · ← → to browse, Esc to close' : ' · Esc to close'}
            </DialogDescription>
            <div className="gate-lightbox-stage">
              {images.length > 1 ? (
                <button type="button" className="gate-lightbox-nav prev" aria-label="Previous image" onClick={() => step(-1)}>
                  <Icon name="chevron-right" size={20} />
                </button>
              ) : null}
              <img src={rawFileUrl(address, current.path ?? '')} alt={evidenceCaption(current)} />
              {images.length > 1 ? (
                <button type="button" className="gate-lightbox-nav next" aria-label="Next image" onClick={() => step(1)}>
                  <Icon name="chevron-right" size={20} />
                </button>
              ) : null}
            </div>
          </DialogContent>
        )}
      </Dialog>
    </div>
  );
}

/** Имя файла без каталогов — подпись миниатюры узка, полный путь — в подсказке. */
function fileName(path: string | undefined): string | undefined {
  return path?.split('/').pop();
}

/** Текст файла прогона; запрос идёт, только когда `enabled`. */
function useRawText(url: string, enabled: boolean): { readonly text?: string; readonly error?: string } {
  const [state, setState] = useState<{ text?: string; error?: string }>({});
  useEffect(() => {
    if (!enabled) return undefined;
    let alive = true;
    fetch(url)
      .then(async (response) => {
        if (!response.ok) throw new Error(`HTTP ${response.status}`);
        return response.text();
      })
      .then((text) => {
        if (alive) setState({ text });
      })
      .catch((cause: unknown) => {
        if (alive) setState({ error: cause instanceof Error ? cause.message : String(cause) });
      });
    return () => {
      alive = false;
    };
  }, [url, enabled]);
  return state;
}

function DocumentView({ address, item }: { readonly address: string; readonly item: EvidenceItem }): JSX.Element {
  const { text, error } = useRawText(rawFileUrl(address, item.path ?? ''), true);
  const [expanded, setExpanded] = useState(false);
  const long =
    text !== undefined && (text.length > DOCUMENT_COLLAPSED_CHARS || text.split('\n').length > DOCUMENT_COLLAPSED_LINES);
  const collapsed = long && !expanded;

  return (
    <article className="gate-doc">
      <header className="gate-doc-head small">
        <Icon name="file-text" size={14} />
        <span className="gate-doc-name">{evidenceCaption(item)}</span>
        <a className="gate-doc-open" href={rawFileUrl(address, item.path ?? '')} target="_blank" rel="noopener noreferrer">
          Open
        </a>
      </header>
      <div className={collapsed ? 'gate-doc-body collapsed' : 'gate-doc-body'}>
        {error !== undefined ? (
          <p className="small dim">Could not load the file ({error}).</p>
        ) : text === undefined ? (
          <p className="small dim">Loading…</p>
        ) : item.media_type === 'text/markdown' ? (
          <Markdown text={text} />
        ) : (
          <pre className="gate-doc-text">{text}</pre>
        )}
      </div>
      {long ? (
        <button type="button" className="gate-more" onClick={() => setExpanded(!expanded)}>
          {expanded ? 'Show less' : 'Show all'}
        </button>
      ) : null}
    </article>
  );
}

function DiffView({ address, item }: { readonly address: string; readonly item: EvidenceItem }): JSX.Element {
  const [open, setOpen] = useState(false);
  const { text, error } = useRawText(rawFileUrl(address, item.path ?? ''), open);
  return (
    <details className="gate-diff" onToggle={(event) => setOpen(event.currentTarget.open)}>
      <summary className="small">
        <span className="gate-diff-title">{item.title ?? 'Changes'}</span> <span className="dim">{diffSummary(item)}</span>
      </summary>
      {error !== undefined ? (
        <p className="small dim">Could not load the summary ({error}).</p>
      ) : (
        <pre className="gate-doc-text">{text ?? 'Loading…'}</pre>
      )}
    </details>
  );
}

/**
 * Живой предпросмотр HTML: фрейм без `allow-same-origin` (и сервер отдаёт
 * файл с `Content-Security-Policy: sandbox`) — скрипты сборки работают, но в
 * непрозрачном источнике, без доступа к витрине и её API. Размер экрана
 * выбирается, фрейм вписывается в карточку масштабом.
 */
export function HtmlPreview({ src, caption }: { readonly src: string; readonly caption: string }): JSX.Element {
  const [viewport, setViewport] = useState<ViewportId>('phone');
  const [available, setAvailable] = useState(0);
  const stage = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const element = stage.current;
    if (element === null || typeof ResizeObserver === 'undefined') return undefined;
    // Внутренний отступ сцены — не место под фрейм.
    const measure = (): void => setAvailable(Math.max(0, element.clientWidth - STAGE_PADDING));
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    measure();
    return () => observer.disconnect();
  }, []);

  const room = available > 0 ? available : PREVIEW_FALLBACK_WIDTH;
  const preset = VIEWPORTS.find((item) => item.id === viewport) ?? VIEWPORTS[0];
  const width = preset.width === 0 ? room : preset.width;
  const height = preset.height === 0 ? PREVIEW_MAX_HEIGHT : preset.height;
  const scale = fitScale(width, height, room, PREVIEW_MAX_HEIGHT);

  return (
    <figure className="gate-preview">
      <figcaption className="gate-preview-bar small">
        <span className="gate-preview-name">{caption}</span>
        <span className="gate-segmented" role="radiogroup" aria-label="Viewport">
          {VIEWPORTS.map((item) => (
            <button
              key={item.id}
              type="button"
              role="radio"
              aria-checked={viewport === item.id}
              className={viewport === item.id ? 'checked' : undefined}
              onClick={() => setViewport(item.id)}
            >
              {item.label}
            </button>
          ))}
        </span>
        <span className="dim gate-preview-size">
          {Math.round(width)} × {height}
          {scale < 1 ? ` at ${Math.round(scale * 100)}%` : ''}
        </span>
        <a className="gate-preview-open" href={src} target="_blank" rel="noopener noreferrer">
          <Icon name="external-link" size={14} />
          Open
        </a>
      </figcaption>
      <div ref={stage} className="gate-preview-stage">
        <div className="gate-preview-frame" style={{ width: width * scale, height: height * scale }}>
          <iframe
            src={src}
            title={caption}
            sandbox="allow-scripts"
            referrerPolicy="no-referrer"
            loading="lazy"
            style={{ width, height, transform: `scale(${scale})` }}
          />
        </div>
      </div>
    </figure>
  );
}
