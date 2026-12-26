# Approval v2 rollout

1. Stop admission, pause dispatch, drain workers and stop all servers. Keep
   waiting approvals in the database. Take a consistent whole-database backup
   and retain the current binaries and credential keys.
2. Deploy the new server, workers and Admin UI together. Run `wormation-server
   migrate` with the installation's normal settings. Existing approval rows
   keep a null review and continue to accept v1 decisions, including Discord.
3. Start the new servers and workers. Run `wormation-server node-versions`.
   Check for live worker reports, `versioned_writes=true` and no missing
   `core.approval@2` capability before resuming admission.
   Existing flows keep their behavior. Upgrade only reviewed drafts. Replace
   Discord button instructions with an authenticated Approvals link for v2.
4. Verify a pending v1 request, then test a v2 request and inspect the chosen
   output. A publication never moves a parked request to a new revision.

Do not roll back binaries against this database. Old sessions are fenced from
writing v2 definitions and claiming v2 runs. If rollback is necessary, stop
all replicas and restore the pre-upgrade database with the matching binaries
and keys. Reconcile subsequent decisions and external effects before resuming
dispatch. A tenant archive is for isolated recovery, not a way to resume waits.
