import { Router } from "express";
import { todoStore } from "../store";
import { HttpError } from "../middleware/errors";

const router = Router();

function parseId(raw: string): number {
  const id = Number(raw);
  if (!Number.isInteger(id) || id <= 0) {
    throw new HttpError(400, "id must be a positive integer");
  }
  return id;
}

// GET /todos
router.get("/", async (_req, res) => {
  res.json(await todoStore.list());
});

// GET /todos/:id
router.get("/:id", async (req, res) => {
  const todo = await todoStore.get(parseId(req.params.id));
  if (!todo) throw new HttpError(404, "Todo not found");
  res.json(todo);
});

// POST /todos  { "title": "..." }
router.post("/", async (req, res) => {
  const { title } = req.body ?? {};
  if (typeof title !== "string" || title.trim() === "") {
    throw new HttpError(400, "title is required and must be a non-empty string");
  }
  res.status(201).json(await todoStore.create(title.trim()));
});

// PATCH /todos/:id  { "title"?: "...", "completed"?: true }
router.patch("/:id", async (req, res) => {
  const id = parseId(req.params.id);
  const { title, completed } = req.body ?? {};
  const changes: { title?: string; completed?: boolean } = {};

  if (title !== undefined) {
    if (typeof title !== "string" || title.trim() === "") {
      throw new HttpError(400, "title must be a non-empty string");
    }
    changes.title = title.trim();
  }
  if (completed !== undefined) {
    if (typeof completed !== "boolean") {
      throw new HttpError(400, "completed must be a boolean");
    }
    changes.completed = completed;
  }

  const todo = await todoStore.update(id, changes);
  if (!todo) throw new HttpError(404, "Todo not found");
  res.json(todo);
});

// DELETE /todos/:id
router.delete("/:id", async (req, res) => {
  if (!(await todoStore.remove(parseId(req.params.id)))) {
    throw new HttpError(404, "Todo not found");
  }
  res.status(204).end();
});

export default router;
