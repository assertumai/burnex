## 1. Граф по определению

- [x] 1.1 `src/parts/ui/pipelines.ts`: `definedLoops` строит по `pipeline.loops` узловой `GraphLoop` (`iterations: 0`, `status: pending`), `toView` передаёт его в `layoutJobs` участникам
- [x] 1.2 `test/ui-pipelines-view.test.ts`: участники цикла несут его в узлах, работа вне цикла — нет

## 2. Рамка на графе

- [x] 2.1 `ui/src/components/JobGraph.tsx`: геометрия с полем под рамку (`geometry`), рамки по `loop.id` (`loopFrames`), подпись (`frameLabel`), обратное ребро в подвале рамки со стрелкой; рамки рисуются под рёбрами и узлами
- [x] 2.2 `ui/src/styles.css`: стили рамки по статусу цикла и метки прохода — общие для обоих экранов; `ui/src/pages/runDetail.css` метку больше не объявляет
- [x] 2.3 `ui/test/graphLoopFrame.test.tsx`: одна рамка с подписью и подсказкой, охват без соседей вне цикла, направление обратного ребра, две рамки и исчерпанный цикл, граф без циклов в прежних размерах

## 3. Документация и проверка

- [x] 3.1 `docs/ui-proposals.md`: рамка цикла и цикл на «Pipelines» отмечены сделанными в `ui-graph-loop-frame`
- [x] 3.2 Проверено вживую на экране «Pipelines» (self-improve, цикл review-fix) и на странице прогона с записью цикла
- [x] 3.3 `npm run check`
