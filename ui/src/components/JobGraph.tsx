import { useCallback, useEffect, useRef, useState, type JSX, type KeyboardEvent } from 'react';

import { StatusIcon, type StatusKind } from '@burnex/ui';
import type { GraphLoop, JobGraph as Graph, GraphNode } from '../api';
import { TABLET_VIEWPORT_QUERY, useMediaQuery, useNarrowViewport } from '../viewport';
import './jobGraph.css';

/**
 * Граф работ по зависимостям — как стадии в gitlab: колонка на уровень,
 * узлы столбиком, связи кривыми между ними.
 *
 * Раскладку считает демон: колонка и строка приходят в снимке. Здесь остаётся
 * геометрия — перевести номера в координаты и провести кривые.
 */

const NODE_WIDTH = 168;
/** Две строки: имя работы и подпись. */
const NODE_HEIGHT = 46;
/**
 * Три строки: имя, подпись и объявленный работой заголовок. Высота общая на
 * весь граф, а не своя у каждого узла: узлы стоят рядами, и разная высота
 * развалила бы ряд.
 */
const NODE_HEIGHT_TITLED = 60;
const GAP_X = 72;
const GAP_Y = 16;
const PADDING = 8;

/**
 * Строка, объявленная работой через `display: { title: … }` и раскрытая
 * демоном против её данных. Прочие ключи подписи показывает карточка работы:
 * в узле места ровно на одну строку.
 */
function titleOf(node: GraphNode): string | undefined {
  const title = node.display?.title;
  return title === undefined || title.trim() === '' ? undefined : title;
}

/**
 * Метка прохода в верхнем правом углу узла участника цикла. Строка короткая и
 * высоту узла не меняет: полное имя цикла и предел — в подсказке узла.
 * Законченный цикл называет число проходов и вердикт, но не «текущий проход»:
 * его читатель спутал бы с идущим.
 */
export function loopLabel(loop: GraphLoop): string {
  if (loop.iterations === 0) return `0/${loop.maxIterations}`;
  if (loop.current !== undefined) return `pass ${loop.current}/${loop.maxIterations}`;
  const passes = `${loop.iterations} ${loop.iterations === 1 ? 'pass' : 'passes'}`;
  return loop.verdict === undefined ? passes : `${passes} · ${loop.verdict}`;
}

/** Ширина знака метки прохода: моноширинный шрифт 10px, знак ≈ 0.6em. */
const LOOP_CHAR_WIDTH = 6;
/** Зазор между обрезанным именем работы и меткой прохода. */
const LOOP_GAP = 6;

/**
 * Ширина обрезки имени работы рядом с меткой прохода. Метка стоит в правом
 * верхнем углу, а имя над подписью поднимается на её высоту: без обрезки
 * длинное имя и `5 passes · exhausted` наслаивались бы друг на друга.
 */
export function idClipWidth(label: string): number {
  return Math.max(0, NODE_WIDTH - 10 - label.length * LOOP_CHAR_WIDTH - LOOP_GAP);
}

function x(column: number): number {
  return PADDING + column * (NODE_WIDTH + GAP_X);
}

function y(row: number, height: number): number {
  return PADDING + row * (height + GAP_Y);
}

/** Связь ведётся кривой Безье: прямые углы между колонками читаются хуже. */
function edgePath(from: GraphNode, to: GraphNode, height: number): string {
  const x1 = x(from.column) + NODE_WIDTH;
  const y1 = y(from.row, height) + height / 2;
  const x2 = x(to.column);
  const y2 = y(to.row, height) + height / 2;
  const bend = Math.max(24, (x2 - x1) / 2);
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
}

/** Рамка экземпляров одной матрицы: колонка и крайние строки. */
export interface MatrixFrame {
  readonly name: string;
  readonly column: number;
  readonly firstRow: number;
  readonly lastRow: number;
  readonly count: number;
}

/**
 * Экземпляры матрицы обводятся одной рамкой — только когда стоят в одной
 * колонке подряд: так их ставит раскладка, если у экземпляров общие
 * зависимости. Разошедшиеся экземпляры (у каждого свои `needs`) рамкой не
 * объединяются — она прошла бы по чужим узлам.
 */
export function matrixFrames(nodes: readonly GraphNode[]): MatrixFrame[] {
  const groups = new Map<string, GraphNode[]>();
  for (const node of nodes) {
    if (node.matrix !== undefined) groups.set(node.matrix, [...(groups.get(node.matrix) ?? []), node]);
  }
  const frames: MatrixFrame[] = [];
  for (const [name, members] of groups) {
    const [first] = members;
    if (first === undefined || members.some((node) => node.column !== first.column)) continue;
    const rows = members.map((node) => node.row).sort((a, b) => a - b);
    const firstRow = rows[0] as number;
    const lastRow = rows[rows.length - 1] as number;
    if (lastRow - firstRow + 1 !== rows.length) continue;
    frames.push({ name, column: first.column, firstRow, lastRow, count: members.length });
  }
  return frames;
}

/** Отступ рамки матрицы от узлов: меньше половины зазора между рядами. */
const FRAME_INSET = 5;

export interface JobGraphProps {
  readonly graph: Graph;
  readonly selected?: string;
  readonly onSelect?: (id: string) => void;
  /** Подпись под именем работы: статус в прогоне, шаги в пайплайне. */
  readonly subtitle?: (node: GraphNode) => string | undefined;
  /**
   * Состояние работы — значком общего языка состояний (`StatusIcon`) в углу
   * узла. Без него узел говорит о состоянии только цветом рамки; пайплайн вне
   * прогона состояния не имеет.
   */
  readonly tone?: (node: GraphNode) => StatusKind | undefined;
}

/**
 * Узел, на который переходит фокус по стрелке: влево и вправо — в соседнюю
 * колонку, к ближайшей по строке работе; вверх и вниз — по своей колонке.
 * Колонки графа — уровни зависимостей, и стрелки ходят вдоль них, как читает
 * глаз.
 */
export function neighbourNode(nodes: readonly GraphNode[], from: GraphNode, key: string): GraphNode | undefined {
  const horizontal = key === 'ArrowRight' ? 1 : key === 'ArrowLeft' ? -1 : 0;
  const vertical = key === 'ArrowDown' ? 1 : key === 'ArrowUp' ? -1 : 0;
  if (horizontal !== 0) {
    return nodes
      .filter((node) => node.column === from.column + horizontal)
      .sort((a, b) => Math.abs(a.row - from.row) - Math.abs(b.row - from.row))[0];
  }
  if (vertical !== 0) {
    return nodes
      .filter((node) => node.column === from.column && (node.row - from.row) * vertical > 0)
      .sort((a, b) => Math.abs(a.row - from.row) - Math.abs(b.row - from.row))[0];
  }
  return undefined;
}

/**
 * Уровни графа сверху вниз — колонки раскладки демона, работы уровня — по его
 * строкам. Так читается граф на узком окне: стадия за стадией.
 */
export function graphLevels(nodes: readonly GraphNode[]): readonly (readonly GraphNode[])[] {
  const levels = new Map<number, GraphNode[]>();
  for (const node of nodes) levels.set(node.column, [...(levels.get(node.column) ?? []), node]);
  return [...levels]
    .sort(([a], [b]) => a - b)
    .map(([, members]) => [...members].sort((a, b) => a.row - b.row));
}

/**
 * Граф на узком окне — список уровней сверху вниз: на телефоне колонки графа
 * не помещались в ширину, и граф уезжал вбок. Работы одного уровня идут
 * вплотную, уровни разделены связкой — порядок зависимостей остаётся виден, а
 * подробности связей (кто кого ждёт) — в подсказке, как и у узла графа.
 */
export function JobList({ graph, selected, onSelect, subtitle, tone }: JobGraphProps): JSX.Element {
  return (
    <ol className="graph-list" aria-label="Job graph">
      {graphLevels(graph.nodes).map((level, index) => (
        <li key={index} className="graph-list-level">
          <ul>
            {level.map((node) => {
              const sub = subtitle?.(node);
              const title = titleOf(node);
              const label = node.loop === undefined ? undefined : loopLabel(node.loop);
              const nodeTone = tone?.(node);
              const hint = node.needs.length === 0 ? undefined : `needs: ${node.needs.join(', ')}`;
              const body = (
                <>
                  <span className="graph-list-glyph" aria-hidden="true">
                    {nodeTone === undefined ? <span className="graph-list-dot" /> : <StatusIcon kind={nodeTone} size={14} />}
                  </span>
                  <span className="graph-list-text">
                    <span className="graph-list-id">{node.id}</span>
                    {title === undefined ? null : <span className="graph-list-title">{title}</span>}
                  </span>
                  <span className="graph-list-sub">{[label, sub].filter((part) => part !== undefined).join(' · ')}</span>
                </>
              );
              const classes = ['graph-list-item'];
              if (nodeTone !== undefined) classes.push(`tone-${nodeTone}`);
              return (
                <li key={node.id}>
                  {onSelect === undefined ? (
                    <span className={classes.join(' ')} title={hint}>
                      {body}
                    </span>
                  ) : (
                    <button
                      type="button"
                      className={classes.join(' ')}
                      aria-pressed={node.id === selected}
                      aria-label={`Job ${node.id}${sub === undefined ? '' : `, ${sub}`}`}
                      title={hint}
                      onClick={() => onSelect(node.id)}
                    >
                      {body}
                    </button>
                  )}
                </li>
              );
            })}
          </ul>
        </li>
      ))}
    </ol>
  );
}

/**
 * Ширина, доступная графу: ширина родителя корня, следимая `ResizeObserver`.
 * Корень меняется (граф ↔ список), а родитель — нет: по нему и решается,
 * помещается ли граф.
 */
function useAvailableWidth(): [(element: Element | null) => void, number | undefined] {
  const [host, setHost] = useState<Element | null>(null);
  const [width, setWidth] = useState<number | undefined>(undefined);
  useEffect(() => {
    if (host === null || typeof ResizeObserver === 'undefined') return undefined;
    const measure = (): void => setWidth(host.clientWidth);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(host);
    return () => observer.disconnect();
  }, [host]);
  const attach = useCallback((element: Element | null) => setHost(element?.parentElement ?? null), []);
  return [attach, width];
}

/** Ширина графа в точках: колонки узлов, зазоры между ними и поля. */
export function graphWidth(graph: Graph): number {
  const columns = Math.max(...graph.nodes.map((node) => node.column)) + 1;
  return x(columns - 1) + NODE_WIDTH + PADDING;
}

export function JobGraph(props: JobGraphProps): JSX.Element {
  const { graph, selected, onSelect, subtitle, tone } = props;
  const elements = useRef(new Map<string, SVGGElement>());
  const narrow = useNarrowViewport();
  const tablet = useMediaQuery(TABLET_VIEWPORT_QUERY);
  const [hostRef, available] = useAvailableWidth();

  if (graph.nodes.length === 0) {
    return <p className="note dim">This graph has no jobs.</p>;
  }
  // Телефон — всегда список; планшет — когда граф не помещается в свою
  // полосу. Широкое окно граф не меняет: длинный граф там прокручивается.
  if (narrow || (tablet && available !== undefined && available < graphWidth(graph))) {
    return (
      <div ref={hostRef} className="graph-list-host">
        <JobList {...props} />
      </div>
    );
  }

  /** Enter и пробел выбирают работу, стрелки переносят фокус к соседней. */
  const onNodeKey = (event: KeyboardEvent<SVGGElement>, node: GraphNode): void => {
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      onSelect?.(node.id);
      return;
    }
    const next = neighbourNode(graph.nodes, node, event.key);
    if (next === undefined) return;
    event.preventDefault();
    elements.current.get(next.id)?.focus();
  };

  const byId = new Map(graph.nodes.map((node) => [node.id, node]));
  const rows = Math.max(...graph.nodes.map((node) => node.row)) + 1;
  const titled = graph.nodes.some((node) => titleOf(node) !== undefined);
  const nodeHeight = titled ? NODE_HEIGHT_TITLED : NODE_HEIGHT;
  const width = graphWidth(graph);
  const height = y(rows - 1, nodeHeight) + nodeHeight + PADDING;

  return (
    <div ref={hostRef} className="graph">
      {/* Граф с выбором работ — группа кнопок, а не картинка: узлы доступны с клавиатуры. */}
      <svg width={width} height={height} role={onSelect === undefined ? 'img' : 'group'} aria-label="Job graph">
        {/*
         * Обрезка по рамке узла. Ни имя работы, ни подпись под ним не
         * ограничены длиной: имя приходит из пайплайна, подпись — из статуса
         * или списка шагов, и достаточно длинной любая из них вылезает за
         * рамку и наезжает на соседний узел. Обрезка внутри перенесённой
         * группы, поэтому одного описания хватает на все узлы.
         */}
        <defs>
          <clipPath id="job-node-box">
            <rect width={NODE_WIDTH - 6} height={nodeHeight} rx={7} />
          </clipPath>
        </defs>
        {matrixFrames(graph.nodes).map((frame) => (
          <rect
            key={`matrix-${frame.name}`}
            className="matrix-group"
            x={x(frame.column) - FRAME_INSET}
            y={y(frame.firstRow, nodeHeight) - FRAME_INSET}
            width={NODE_WIDTH + FRAME_INSET * 2}
            height={y(frame.lastRow, nodeHeight) - y(frame.firstRow, nodeHeight) + nodeHeight + FRAME_INSET * 2}
            rx={10}
          >
            <title>{`matrix ${frame.name}: ${frame.count} instances`}</title>
          </rect>
        ))}
        {graph.edges.map((edge) => {
          const from = byId.get(edge.from);
          const to = byId.get(edge.to);
          if (from === undefined || to === undefined) return null;
          // Пропуск, унаследованный от пропущенного предшественника, — не
          // отмена: условие сработало как задумано, и красная черта здесь
          // кричала бы об отказе, которого не было.
          const cascade = edge.blocking && from.status === 'skipped';
          return (
            <path
              key={`${edge.from}->${edge.to}`}
              className={cascade ? 'edge cascade' : edge.blocking ? 'edge blocking' : 'edge'}
              d={edgePath(from, to, nodeHeight)}
            >
              {/* Ребро к пропущенной работе называет виновника прямо в подсказке. */}
              <title>
                {cascade
                  ? `${edge.to} skipped because ${edge.from} was skipped`
                  : edge.blocking
                    ? `${edge.to} canceled by the outcome of ${edge.from}`
                    : `${edge.to} waits for ${edge.from}`}
              </title>
            </path>
          );
        })}

        {graph.nodes.map((node, index) => {
          const classes = ['node'];
          if (node.conditional) classes.push('conditional');
          if (node.status !== undefined) classes.push(`status-${node.status}`);
          if (node.id === selected) classes.push('selected');
          const sub = subtitle?.(node);
          const title = titleOf(node);
          const label = node.loop === undefined ? undefined : loopLabel(node.loop);
          // Без подписи имя стоит ниже метки и с ней не пересекается.
          const idClip = label === undefined || sub === undefined ? undefined : `job-node-id-${index}`;
          const nodeTone = tone?.(node);
          if (nodeTone !== undefined) classes.push(`tone-${nodeTone}`);

          return (
            <g
              key={node.id}
              ref={(element) => {
                if (element === null) elements.current.delete(node.id);
                else elements.current.set(node.id, element);
              }}
              className={classes.join(' ')}
              transform={`translate(${x(node.column)}, ${y(node.row, nodeHeight)})`}
              onClick={() => onSelect?.(node.id)}
              {...(onSelect === undefined
                ? {}
                : {
                    role: 'button',
                    tabIndex: 0,
                    'aria-pressed': node.id === selected,
                    'aria-label': `Job ${node.id}${sub === undefined ? '' : `, ${sub}`}`,
                    onKeyDown: (event: KeyboardEvent<SVGGElement>) => onNodeKey(event, node),
                  })}
            >
              <rect className="node-box" width={NODE_WIDTH} height={nodeHeight} rx={7} />
              {idClip === undefined || label === undefined ? null : (
                <clipPath id={idClip}>
                  <rect width={idClipWidth(label)} height={nodeHeight} />
                </clipPath>
              )}
              <text x={10} y={sub === undefined ? 27 : 20} clipPath={`url(#${idClip ?? 'job-node-box'})`}>
                {node.id}
              </text>
              {sub === undefined ? null : (
                <text className="sub" x={10} y={35} clipPath="url(#job-node-box)">
                  {sub}
                </text>
              )}
              {node.loop === undefined || label === undefined ? null : (
                <text
                  className={node.loop.verdict === 'exhausted' ? 'loop-label failed' : 'loop-label'}
                  x={NODE_WIDTH - 10}
                  y={14}
                  textAnchor="end"
                >
                  {label}
                </text>
              )}
              {title === undefined ? null : (
                <text className="sub display" x={10} y={50} clipPath="url(#job-node-box)">
                  {title}
                </text>
              )}
              {/* Значок состояния в правом нижнем углу, на подложке: длинная подпись под него не заходит. */}
              {nodeTone === undefined ? null : (
                <g className="node-glyph" transform={`translate(${NODE_WIDTH - 24}, ${nodeHeight - 22})`} aria-hidden="true">
                  <StatusIcon kind={nodeTone} size={14} />
                </g>
              )}
              <title>
                {[
                  title === undefined ? undefined : title,
                  node.loop === undefined
                    ? undefined
                    : `loop ${node.loop.id}: up to ${node.loop.maxIterations} passes`,
                  node.matrix === undefined ? undefined : `instance of matrix ${node.matrix}`,
                  node.needs.length === 0 ? 'no dependencies' : `needs: ${node.needs.join(', ')}`,
                  node.on === 'success' ? undefined : `on: ${node.on}`,
                  node.if === undefined ? undefined : `if: ${node.if}`,
                  node.blockedBy.length === 0
                    ? undefined
                    : `canceled by the outcome of: ${node.blockedBy.join(', ')}`,
                ]
                  .filter((line): line is string => line !== undefined)
                  .join('\n')}
              </title>
            </g>
          );
        })}
      </svg>
    </div>
  );
}
