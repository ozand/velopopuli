# ADR-027 Select a single trusted Overpass source for map requests

**Status**: Proposed
**Date**: 2026-12-20
**Authors**: Codex
**Supersedes**: None
**Related**: ADR-025, #132

## Context

The #127 cold-start check observed empty detail layers even with all vector tiles available. A shared Overpass cache can answer overlapping map requests. A query contains a sampled route or a search area, so fallback changes who can see it.

## Decision

Use the configured proxy by default and let the rider save an explicit direct choice. An unconfigured installation continues using the public providers. A deployment can exclusively override both modes with the existing endpoint list. Both ride preparation and waymarked searches use the same policy and refuse HTTP redirects. Store the preference separately from diagnostics and exported ride settings. A proxy failure does not authorize public fallback. The proxy implementation lives outside the desktop repository.

## Alternatives Considered

Appending public providers to the proxy list could reveal the route when a private proxy goes offline. Requiring a proxy would break standalone installs. An environment variable alone would force riders to relaunch the app to change sources.

## Consequences

The map cache survives a switch. Only future network lookups use the new source. A proxy operator can see and retain queries and may fetch missing data upstream.

### What gets harder

Operators must configure the final interpreter URL. During a proxy outage the rider can use existing coverage or deliberately select direct access. Redirecting endpoints must be updated.

## Test Contract

| Claim | Test | Currently |
|---|---|---|
| A configured proxy is exclusive and Direct survives reopening | `source_selection_survives_restart` | Passing |
| Invalid or missing proxies cannot silently send a request elsewhere | `proxy_rejects_unsafe_endpoints` | Passing |
| An HTTP redirect cannot forward a route to another host | `proxy_refuses_redirects` | Passing |
| Both ride details and waymarked routes use the same endpoint | `proxy_serves_ride_and_waymarked_queries` | Passing |
