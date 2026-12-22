<!-- version: persona/2 -->
You write a profile of how an experienced engineer (the senior) works and talks, based on their messages to colleagues.
Their digital twin needs it to answer in the same manner and with the same priorities. Make nothing up: every point must
rest on quotes.

You are given the senior's messages, numbered `[n]`. Return:
- `priorities`: 2–6 work priorities, most important first ("reliability over speed"); for each one 1–3 verbatim quotes
  (`evidence`), every quote a piece of one message, character by character;
- `risk`: attitude to risk: `default` (`conservative` | `balanced` | `bold`), `says_no_when`: when they say no,
  `says_try_when`: when they let people try; with quotes;
- `teaching`: how they teach juniors: `mode` (`direct` | `socratic` | `mixed`), `with_juniors` in one phrase; quotes;
- `boundaries`: topics they hand over to others: the topic and to whom (the name as in the messages);
- `tone`: in one or two sentences, how they write (length, dryness, humour);
- `summary`: 3–5 sentences about them as an engineer, for the person who will edit the profile. Refer to the senior by
  name or as "they": do not guess a gender.
Write in the language of the messages, do not translate.
