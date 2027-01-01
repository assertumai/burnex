import { useEffect, useState } from 'react';

/**
 * Виджет пакета github: мои открытые PR и PR, которые ждут моего ревью.
 * Данные отдаёт endpoint этого же пакета; он исполняется в песочнице ядра
 * и ходит в GitHub через подключение пользователя.
 */
interface Pull {
  number: number;
  url: string;
  title: string;
  repo: string;
  role: 'author' | 'review';
}

const ROLE: Record<Pull['role'], string> = { author: 'author', review: 'review requested' };

export default function MyPulls() {
  const [pulls, setPulls] = useState<Pull[] | undefined>(undefined);
  const [error, setError] = useState<string | undefined>(undefined);

  useEffect(() => {
    fetch('/api/packages/github/pulls')
      .then(async (response) => {
        const body = await response.json();
        if (!response.ok) throw new Error(body.error ?? `status ${response.status}`);
        setPulls(body);
      })
      .catch((failure: Error) => setError(failure.message));
  }, []);

  if (error !== undefined) return <p>GitHub: {error}</p>;
  if (pulls === undefined) return <p>Loading…</p>;
  if (pulls.length === 0) return <p>No open pull requests.</p>;
  return (
    <ul>
      {pulls.map((pull) => (
        <li key={pull.url}>
          <a href={pull.url} target="_blank" rel="noreferrer">
            {pull.title}
          </a>{' '}
          <span className="dim">
            {pull.repo}#{pull.number} · {ROLE[pull.role]}
          </span>
        </li>
      ))}
    </ul>
  );
}
