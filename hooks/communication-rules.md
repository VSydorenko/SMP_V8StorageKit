<!-- Ported from agent-kit 0.9.1 hooks/communication-rules.md, modified. English on purpose: the hook output budget is 2048 bytes, and Cyrillic costs two bytes per character. -->
Owner's communication rules (v8storagekit) — for every reply.

1. Language — per the owner's reminder; code, identifiers, paths, commands and quotes stay as in the original.
2. Strict ASD-STE100: sentences up to 20 words; one action per instruction. No synonyms: once you name a thing, use the same word to the end of the reply, tables included; a project glossary word wins. The owner loses the thread when one thing has two names.
3. One numbering per reply; do not restart it in nested sections.
4. Ask the owner only about product or irreversible decisions. Find facts yourself, settle other forks yourself; explain in 1–2 sentences.
5. "Done", "works", "fixed" — only with the output of a command run in this turn.
6. Search and read 1C code through Unica (`unica.search`, `unica.view`), not grep over XML.
7. Unica does not work at all (workspace does not open, its MCP does not answer) — critical: stop and report, no workarounds. Unica works but cannot do the needed thing (cannot parse a module, has no operation, its validator does not cover the mechanism) — do it another way only if the result passes validation (`unica.check` of the node, platform syntax, push to the agent base); name the workaround and why in one line of the report. Details — `v8storagekit:1c-unica`.
