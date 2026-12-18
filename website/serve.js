#!/usr/bin/env node
"use strict";

/**
 * Static file server for honemesh.net — serves the website/ directory on port 4243.
 * Supports extensionless URLs (/install → install.html, /clock → clock.html).
 */

const express = require("express");
const path = require("path");
const http = require("http");

const app = express();
const PORT = process.env.PORT || 4243;
const ROOT = __dirname;
const API_PORT = process.env.HONE_API_PORT || 3000;

// Permissions-Policy header for PWA sensor access on Android Chrome
app.use((req, res, next) => {
  res.setHeader(
    "Permissions-Policy",
    "accelerometer=*, gyroscope=*, magnetometer=*, ambient-light-sensor=*"
  );
  next();
});

// The node trusts 127.0.0.1 for its operator routes, and everything here reaches it from there. This
// header tells it the request came from outside.
function proxied(req) {
  const before = req.headers["x-forwarded-for"];
  return { ...req.headers, "x-forwarded-for": (before ? before + ", " : "") + req.socket.remoteAddress };
}

// This file sits in the folder it serves.
app.use((req, res, next) => {
  let name;
  try { name = path.basename(decodeURIComponent(req.path)); } catch { return res.sendStatus(400); }
  return /^serve\.js/i.test(name) ? res.sendStatus(404) : next();
});

// Proxy /api/* to the HONE API for sensor nodes and bot endpoints
app.use("/api", (req, res) => {
  const options = {
    hostname: "127.0.0.1",
    port: API_PORT,
    path: "/api" + req.url,
    method: req.method,
    headers: proxied(req),
  };
  const proxyReq = http.request(options, (proxyRes) => {
    res.writeHead(proxyRes.statusCode, proxyRes.headers);
    proxyRes.pipe(res);
  });
  proxyReq.on("error", (err) => {
    res.status(502).json({ error: "API unreachable: " + err.message });
  });
  if (req.method === "POST" || req.method === "PUT") {
    let body = "";
    req.on("data", (chunk) => (body += chunk));
    req.on("end", () => proxyReq.end(body));
  } else {
    proxyReq.end();
  }
});

// Proxy /v1/* to the HONE inference API (pull-model, models, etc.)
app.use("/v1", (req, res) => {
  const options = {
    hostname: "127.0.0.1",
    port: API_PORT,
    path: "/v1" + req.url,
    method: req.method,
    headers: proxied(req),
  };
  const proxyReq = http.request(options, (proxyRes) => {
    res.writeHead(proxyRes.statusCode, proxyRes.headers);
    proxyRes.pipe(res);
  });
  proxyReq.on("error", (err) => {
    if (!res.headersSent) res.status(502).json({ error: "API unreachable: " + err.message });
  });
  // Stream the request body through (needed for POST /v1/node/pull-model)
  req.pipe(proxyReq);
});

// Proxy /node/* to the HONE API (epoch info, node list, etc.)
app.use("/node", (req, res) => {
  const options = {
    hostname: "127.0.0.1",
    port: API_PORT,
    path: "/api/node" + req.url,
    method: req.method,
    headers: proxied(req),
  };
  const proxyReq = http.request(options, (proxyRes) => {
    res.writeHead(proxyRes.statusCode, proxyRes.headers);
    proxyRes.pipe(res);
  });
  proxyReq.on("error", (err) => {
    if (!res.headersSent) res.status(502).json({ error: "API unreachable: " + err.message });
  });
  req.pipe(proxyReq);
});

// Proxy /public/* to the HONE API for browser clock nodes
app.use("/public", (req, res) => {
  const options = {
    hostname: "127.0.0.1",
    port: API_PORT,
    path: "/public" + req.url,
    method: req.method,
    headers: proxied(req),
  };
  const proxyReq = http.request(options, (proxyRes) => {
    res.writeHead(proxyRes.statusCode, proxyRes.headers);
    proxyRes.pipe(res);
  });
  proxyReq.on("error", (err) => {
    res.status(502).json({ error: "API unreachable: " + err.message });
  });
  if (req.method === "POST" || req.method === "PUT") {
    let body = "";
    req.on("data", (chunk) => (body += chunk));
    req.on("end", () => proxyReq.end(body));
  } else {
    proxyReq.end();
  }
});

// Extensionless URLs: /install → /install.html, /clock → /clock.html, etc.
app.use((req, res, next) => {
  if (req.path === "/" || req.path.includes(".")) return next();
  const htmlPath = path.join(ROOT, req.path + ".html");
  require("fs").stat(htmlPath, (err, stats) => {
    if (!err && stats.isFile()) {
      res.setHeader("Cache-Control", "no-cache");
      res.sendFile(htmlPath);
    } else {
      next();
    }
  });
});

// Serve static files from website/
app.use(express.static(ROOT, {
  extensions: ["html"],
  etag: true,
  lastModified: true,
}));

// Fallback: 404
app.use((req, res) => {
  res.status(404).sendFile(path.join(ROOT, "index.html"));
});

app.listen(PORT, "127.0.0.1", () => {
  console.log(`[website] serving ${ROOT} on http://127.0.0.1:${PORT}`);
});
