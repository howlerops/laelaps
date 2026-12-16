-- M2-008f: thread_hosts rows go with their org and their machine.
--
-- thread_hosts has no foreign keys (0006: dev machines have no `machines` row), so nothing
-- removed a row when its org was deleted (which cascades to the org's machines) or when a
-- machine row was deleted. These triggers do it. Revoking a machine (`DELETE
-- /v1/machines/{id}` sets `revoked_at`, the row stays) keeps its threads, so their history
-- stays readable to the org.

CREATE TRIGGER thread_hosts_gone_with_org AFTER DELETE ON orgs
BEGIN
  DELETE FROM thread_hosts WHERE org_id = OLD.id;
END;

CREATE TRIGGER thread_hosts_gone_with_machine AFTER DELETE ON machines
BEGIN
  DELETE FROM thread_hosts WHERE machine_id = OLD.id AND org_id = OLD.org_id;
END;
