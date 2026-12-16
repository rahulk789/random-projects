import express from "express";
import todosRouter from "./routes/todos";
import { errorHandler, notFound } from "./middleware/errors";

export const app = express();

app.use(express.json());

app.get("/health", (_req, res) => {
  res.json({ status: "ok", uptime: process.uptime() });
});

app.use("/todos", todosRouter);

app.use(notFound);
app.use(errorHandler);
