Добавь в пакет команду `request-review`: она просит ревью у людей.

- Вход: JSON `{"repo": "владелец/имя", "number": 12, "reviewers": ["anna", "boris"]}`.
- Запрос: `POST /repos/{repo}/pulls/{number}/requested_reviewers` с телом `{"reviewers": [...]}`.
- GitHub отвечает объектом PR, в нём массив `requested_reviewers`, у каждого есть `login`.
- Ответ команды: JSON `{"requested": ["anna", "boris"]}` — логины из ответа GitHub, отсортированные по алфавиту.
- Если GitHub ответил ошибкой (например, 422), команда возвращает ошибку с текстом GitHub.
