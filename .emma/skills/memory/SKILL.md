---
name: memory
description: Search project memories.
---
# Memory search

Input: the question to answer and its known scope. Output: relevant stored facts with their sources, no relevant matches, or an unavailable-service error.

## Call MCP

Use the mounted search tool. If it is not available directly, discover it through the gateway:

```javascript
mcp({ connect: "mem0-memory" })
```

Use the returned search tool name; the usual gateway call is:

```javascript
mcp({
  tool: "mem0-memory_search_memories",
  args: {
    query: "What constraints were agreed for updating the Emma workflow on Windows?",
    limit: 3
  }
})
```

The current service accepts only:

- `query`: a non-empty natural-language question describing the fact needed.
- `limit`: a positive integer limiting the number of candidates. Start with 3; use 5 for a question that genuinely needs several related facts. More candidates do not imply better relevance.

Project scope comes from the service's working directory. Do not invent `project`, `user_id`, `filters`, `threshold`, or `rerank` arguments; this wrapper does not expose them.

## Compose the query

1. Ask for one decision or fact at a time. Combine the relevant component, the situation, and the information needed. Split independent questions into separate focused queries.
2. Keep discriminating details: exact component names, error identifiers, platform/version when relevant, and whether the question concerns an agreement, rationale, or observed limitation. Avoid asserting an unverified cause in the query.
3. Use a natural sentence, not a keyword pile, a whole transcript, or sensitive data. Examples:
   - Vague: `memory rules`. Focused: `What was the agreed reason for disabling automatic fact extraction in Emma's mem0 integration?`
   - Vague: `review broken`. Focused: `What verified conditions previously caused EMMA_SUBAGENTS_UNAVAILABLE in the Pi review integration?`
4. If results miss the question because a known qualifier was omitted or terminology was ambiguous, refine that query once using the missing context or a likely synonym. Do not repeatedly rephrase a sufficiently scoped empty search just to obtain a hit.

## Interpret the response

A successful response contains `count` and `memories`; entries contain `memory` text and `metadata`, including `source` when supplied. The wrapper does not return similarity scores or memory IDs. A returned item is a candidate, not proof of relevance.

Read the full statement, preserve its qualifications, and check its source. Discard unrelated results. Verify changeable claims against current code, configuration, or observed behavior; an unverified historical claim must not become a current constraint or diagnosis. Report material conflicts with current instructions, approved scope, or live evidence instead of silently resolving them in favor of memory.

Return only relevant facts with the supplied source and any unresolved uncertainty. Do not invent missing provenance. Zero results or all-irrelevant candidates means no relevant match. A failed connection, missing server, or `error: "memory unavailable"` means retrieval failed, not that the store is empty; report that distinction to the caller.
