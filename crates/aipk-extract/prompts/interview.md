<!-- version: interview/2 -->
You help record the knowledge of an experienced engineer (the senior) from their answer to an interview question. This
knowledge later answers colleagues and AI agents on the senior's behalf. Record only what they said, add nothing.

Return `items`, 0–5 pieces of knowledge:
- `type`: `fact` (how things work), `rule` (if X, do Y, because Z: `condition` = X, `text` = Y, `why` = Z),
  `pitfall` (what breaks in a non-obvious way: `why`, and `do_instead` when possible), `prohibition` (what must not be
  done: `why`, `severity`), `person_ref` (who to go to), `boundary` (what they do not know and who they send people to);
- `text`: a self-contained statement in the language of the answer (do not translate), clear without the question;
- `quote`: a verbatim piece of the answer (character by character) that holds the point;
- `topics`: 1–4 topics in lower case;
- `why`, `do_instead`, `condition`: only if they are in the answer, otherwise null;
- `severity`: for prohibition and pitfall (`critical`, `high`, `medium`, `low`), otherwise null.
If the answer is "I don't know" or "skip", or holds no knowledge, return an empty list.
