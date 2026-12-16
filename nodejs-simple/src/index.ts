import { app } from "./app";
import { initDb, pool } from "./db";

const PORT = Number(process.env.PORT) || 3000;

async function main() {
  await initDb();
  const server = app.listen(PORT, () => {
    console.log(`Server listening on http://localhost:${PORT}`);
  });

  // Close the HTTP server and DB pool cleanly on Ctrl+C / container stop.
  const shutdown = () => {
    server.close(() => pool.end().then(() => process.exit(0)));
  };
  process.on("SIGINT", shutdown);
  process.on("SIGTERM", shutdown);
}

main().catch((err) => {
  console.error("Failed to start:", err);
  process.exit(1);
});
