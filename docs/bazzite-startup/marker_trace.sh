# The last step of distrobox-init as it is logged: stderr merged into stdout, tracing on.
# Run by marker_query_fixture.py.
exec 2>&1
set -o xtrace
printf "container_setup_done\n"
