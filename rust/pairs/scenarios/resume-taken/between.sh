# Продолжение первого прогона, которое ещё идёт: процесс с PID 1 жив всегда.
node -e '
const fs = require("node:fs"), path = require("node:path");
const first = process.env.RUN_DIR, id = "2020-01-01T00-00-00Z-ffffff";
const read = (name) => JSON.parse(fs.readFileSync(path.join(first, name), "utf8"));
const other = path.join(path.dirname(first), id);
fs.mkdirSync(other);
const manifest = { ...read("run.json"), run_id: id, pid: 1, started_at: new Date().toISOString(), resumed_from: path.basename(first) };
for (const field of ["finished_at", "status", "exit_code"]) delete manifest[field];
const status = { ...read("status.json"), run_id: id, status: "running" };
const tree = status.jobs[1].workspace.path;
status.jobs = status.jobs.map((job) => ({ id: job.id, status: "pending", steps: [] }));
fs.writeFileSync(path.join(other, "run.json"), JSON.stringify(manifest));
fs.writeFileSync(path.join(other, "status.json"), JSON.stringify(status));
fs.writeFileSync(path.join(tree, "foreign.txt"), "чужая правка\n");
fs.symlinkSync(tree, path.join(process.env.HOME, "taken"));
'
