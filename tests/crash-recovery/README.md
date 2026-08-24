# Crash-Recovery Tests

Place process-kill and fault-injection scenarios here when transactional storage exists.

Each scenario must verify database state, published files, task ownership, import locks, and FIFO order after restart. A process exit alone is not a sufficient assertion.

