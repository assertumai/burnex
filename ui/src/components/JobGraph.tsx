import type { JSX } from 'react';

import type { GraphLoop, JobGraph as Graph, GraphNode } from '../api';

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

/** Поле рамки цикла вокруг узлов участников: слева и справа. */
const FRAME_PAD = 8;
/** Шапка рамки над узлами: строка имени цикла. */
const FRAME_HEAD = 18;
/**
 * Подвал рамки под узлами: дуга обратного ребра. Внизу, а не в шапке: над
 * узлом стоит его метка прохода (`0/2`, `pass 1/2`), и наконечник ребра лёг бы
 * на неё.
 */
const FRAME_FOOT = 22;

/**
 * Геометрия графа. С циклами граф раздвигается: поле вокруг рисунка — на
 * рамку, промежуток между рядами — на шапку рамки, чтобы шапка участника во
 * втором ряду не ложилась на узел первого. Без циклов — прежние размеры.
 */
export interface Geometry {
  readonly nodeHeight: number;
  readonly left: number;
  readonly top: number;
  /** Поле под нижним рядом: с циклами — на подвал рамки. */
  readonly bottom: number;
  readonly gapY: number;
}

export function geometry(nodeHeight: number, hasLoops: boolean): Geometry {
  if (!hasLoops) return { nodeHeight, left: PADDING, top: PADDING, bottom: PADDING, gapY: GAP_Y };
  return {
    nodeHeight,
    left: PADDING + FRAME_PAD,
    top: PADDING + FRAME_HEAD,
    bottom: PADDING + FRAME_FOOT,
    gapY: GAP_Y + FRAME_HEAD + FRAME_FOOT,
  };
}

function x(column: number, g: Geometry): number {
  return g.left + column * (NODE_WIDTH + GAP_X);
}

function y(row: number, g: Geometry): number {
  return g.top + row * (g.nodeHeight + g.gapY);
}

/** Связь ведётся кривой Безье: прямые углы между колонками читаются хуже. */
function edgePath(from: GraphNode, to: GraphNode, g: Geometry): string {
  const x1 = x(from.column, g) + NODE_WIDTH;
  const y1 = y(from.row, g) + g.nodeHeight / 2;
  const x2 = x(to.column, g);
  const y2 = y(to.row, g) + g.nodeHeight / 2;
  const bend = Math.max(24, (x2 - x1) / 2);
  return `M ${x1} ${y1} C ${x1 + bend} ${y1}, ${x2 - bend} ${y2}, ${x2} ${y2}`;
}

/** Рамка цикла по группе работ: прямоугольник вокруг участников и обратное ребро. */
export interface LoopFrame {
  readonly id: string;
  readonly members: readonly string[];
  readonly maxIterations: number;
  readonly status: GraphLoop['status'];
  readonly verdict?: GraphLoop['verdict'];
  readonly x: number;
  readonly y: number;
  readonly width: number;
  readonly height: number;
  /** Путь обратного ребра: от последнего участника к первому, поверх узлов. */
  readonly back: string;
}

/** Подпись рамки: имя цикла и предел проходов. Число сделанных проходов — в узлах. */
export function frameLabel(frame: Pick<LoopFrame, 'id' | 'maxIterations'>): string {
  return `↻ ${frame.id} · max ${frame.maxIterations}`;
}

/**
 * Рамки циклов. Участники — узлы с одним и тем же `loop.id`; рамка — их общий
 * охват с полем, обратное ребро — от узла правее всех (а в одной колонке —
 * ниже всех) к узлу левее всех: так проход возвращается к началу. Узлы вне
 * цикла, оказавшиеся внутри охвата, рамка не обходит: раскладка колонок
 * ставит участников рядом, а перестраивать её ради рамки — менять граф.
 */
export function loopFrames(nodes: readonly GraphNode[], g: Geometry): LoopFrame[] {
  const groups = new Map<string, GraphNode[]>();
  for (const node of nodes) {
    if (node.loop === undefined) continue;
    const group = groups.get(node.loop.id) ?? [];
    group.push(node);
    groups.set(node.loop.id, group);
  }

  return [...groups.entries()].flatMap(([id, members]) => {
    const loop = members.find((node) => node.loop !== undefined)?.loop;
    if (loop === undefined) return [];
    const left = Math.min(...members.map((node) => x(node.column, g))) - FRAME_PAD;
    const right = Math.max(...members.map((node) => x(node.column, g))) + NODE_WIDTH + FRAME_PAD;
    const top = Math.min(...members.map((node) => y(node.row, g))) - FRAME_HEAD;
    const bottom = Math.max(...members.map((node) => y(node.row, g))) + g.nodeHeight + FRAME_FOOT;

    const order = (a: GraphNode, b: GraphNode): number => a.column - b.column || a.row - b.row;
    const sorted = [...members].sort(order);
    const first = sorted[0];
    const last = sorted[sorted.length - 1];
    if (first === undefined || last === undefined) return [];

    let back: string;
    if (last.column !== first.column) {
      // Дуга по подвалу рамки: от низа последнего участника к низу первого.
      const sx = x(last.column, g) + 40;
      const sy = y(last.row, g) + g.nodeHeight;
      const ex = x(first.column, g) + NODE_WIDTH - 40;
      const ey = y(first.row, g) + g.nodeHeight;
      const trough = bottom - 4;
      back = `M ${sx} ${sy} C ${sx} ${trough}, ${ex} ${trough}, ${ex} ${ey}`;
    } else {
      // Участники одной колонки (или один участник): дуга по правому полю.
      const sx = x(last.column, g) + NODE_WIDTH;
      const sy = y(last.row, g) + g.nodeHeight * (last === first ? 0.7 : 0.5);
      const ey = y(first.row, g) + g.nodeHeight * (last === first ? 0.3 : 0.5);
      const bend = right - 2;
      back = `M ${sx} ${sy} C ${bend} ${sy}, ${bend} ${ey}, ${sx} ${ey}`;
    }

    return [{
      id,
      members: members.map((node) => node.id),
      maxIterations: loop.maxIterations,
      status: loop.status,
      ...(loop.verdict === undefined ? {} : { verdict: loop.verdict }),
      x: left,
      y: top,
      width: right - left,
      height: bottom - top,
      back,
    }];
  });
}

export interface JobGraphProps {
  readonly graph: Graph;
  readonly selected?: string;
  readonly onSelect?: (id: string) => void;
  /** Подпись под именем работы: статус в прогоне, шаги в пайплайне. */
  readonly subtitle?: (node: GraphNode) => string | undefined;
}

export function JobGraph({ graph, selected, onSelect, subtitle }: JobGraphProps): JSX.Element {
  if (graph.nodes.length === 0) {
    return <p className="note dim">This graph has no jobs.</p>;
  }

  const byId = new Map(graph.nodes.map((node) => [node.id, node]));
  const rows = Math.max(...graph.nodes.map((node) => node.row)) + 1;
  const columns = Math.max(...graph.nodes.map((node) => node.column)) + 1;
  const titled = graph.nodes.some((node) => titleOf(node) !== undefined);
  const nodeHeight = titled ? NODE_HEIGHT_TITLED : NODE_HEIGHT;
  const g = geometry(nodeHeight, graph.nodes.some((node) => node.loop !== undefined));
  const frames = loopFrames(graph.nodes, g);
  const width = x(columns - 1, g) + NODE_WIDTH + g.left;
  const height = y(rows - 1, g) + nodeHeight + g.bottom;

  return (
    <div className="graph">
      <svg width={width} height={height} role="img" aria-label="Job graph">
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
          {frames.length === 0 ? null : (
            <marker id="loop-arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" orient="auto">
              <path d="M 0 0 L 8 4 L 0 8 z" />
            </marker>
          )}
        </defs>
        {/* Рамки — под рёбрами и узлами: они фон, а не содержимое. */}
        {frames.map((frame) => {
          const classes = ['loop-frame', `status-${frame.status}`];
          if (frame.verdict === 'exhausted') classes.push('failed');
          return (
            <g key={`loop-${frame.id}`} className={classes.join(' ')}>
              <rect x={frame.x} y={frame.y} width={frame.width} height={frame.height} rx={10} />
              <text x={frame.x + 8} y={frame.y + 14}>
                {frameLabel(frame)}
              </text>
              <path className="loop-back" d={frame.back} markerEnd="url(#loop-arrow)" />
              <title>{`loop ${frame.id}: ${frame.members.join(' → ')}, up to ${frame.maxIterations} passes`}</title>
            </g>
          );
        })}
        {graph.edges.map((edge) => {
          const from = byId.get(edge.from);
          const to = byId.get(edge.to);
          if (from === undefined || to === undefined) return null;
          return (
            <path
              key={`${edge.from}->${edge.to}`}
              className={edge.blocking ? 'edge blocking' : 'edge'}
              d={edgePath(from, to, g)}
            >
              {/* Ребро к пропущенной работе называет виновника прямо в подсказке. */}
              <title>
                {edge.blocking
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

          return (
            <g
              key={node.id}
              className={classes.join(' ')}
              transform={`translate(${x(node.column, g)}, ${y(node.row, g)})`}
              onClick={() => onSelect?.(node.id)}
            >
              <rect width={NODE_WIDTH} height={nodeHeight} rx={7} />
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
              <title>
                {[
                  title === undefined ? undefined : title,
                  node.loop === undefined
                    ? undefined
                    : `loop ${node.loop.id}: up to ${node.loop.maxIterations} passes`,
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
