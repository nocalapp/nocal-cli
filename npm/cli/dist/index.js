#!/usr/bin/env node
// The TypeScript build of @nocal/cli (0.3.0 and earlier) ran from this
// file, and its agent companion service still runs
// `node <this file> agent serve ...`. Keep the file, so such a service
// starts the nocal program through the launcher after an npm update.
"use strict";
require("../bin/nocal.cjs");
