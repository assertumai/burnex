Добавь в пакет команду `merge-status`: она сообщает, можно ли слить PR.

- Вход: JSON `{"repo": "владелец/имя", "number": 12}`.
- Запрос: `GET /repos/{repo}/pulls/{number}`.
- Из ответа GitHub нужны поля `state`, `draft`, `mergeable`, `head.ref`, `base.ref`.
- Ответ команды: JSON `{"state": "open", "draft": false, "mergeable": "yes", "head": "feature", "base": "main"}`.
- Поле `mergeable` у GitHub бывает `true`, `false` или `null` (ещё не посчитано). В ответе команды это строки `"yes"`, `"no"` и `"unknown"`.
