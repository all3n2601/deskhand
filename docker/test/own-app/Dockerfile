# syntax=docker/dockerfile:1
#
# The way docs/sandbox.md says to add an app of your own, as a test: an image FROM the sandbox image that puts a start
# script in /etc/deskhand-sandbox/start.d. Its app is a small GTK3 window (`smoke-own-app`, a button "Own button"), so
# nothing is installed and no network is needed. CI (job docker-sandbox) builds it on top of the image it just built and
# runs the smoke test in it with DESKHAND_SMOKE_OWN_APP=smoke-own-app:
#
#   docker build --build-arg BASE=deskhand-sandbox:ci -t deskhand-sandbox-own:ci docker/test/own-app
#
# A real derived image installs its app here (USER root, apt-get install ..., USER agent) and starts it the same way.
ARG BASE=deskhand-sandbox
FROM ${BASE}
COPY --chmod=0755 50-own-app /etc/deskhand-sandbox/start.d/50-own-app
