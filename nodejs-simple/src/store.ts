import { pool } from "./db";
import { Todo } from "./types";

interface TodoRow {
  id: number;
  title: string;
  completed: boolean;
  created_at: Date;
}

function toTodo(row: TodoRow): Todo {
  return {
    id: row.id,
    title: row.title,
    completed: row.completed,
    createdAt: row.created_at.toISOString(),
  };
}

const COLUMNS = "id, title, completed, created_at";

export const todoStore = {
  async list(): Promise<Todo[]> {
    const { rows } = await pool.query<TodoRow>(`SELECT ${COLUMNS} FROM todos ORDER BY id`);
    return rows.map(toTodo);
  },

  async get(id: number): Promise<Todo | undefined> {
    const { rows } = await pool.query<TodoRow>(`SELECT ${COLUMNS} FROM todos WHERE id = $1`, [id]);
    return rows[0] ? toTodo(rows[0]) : undefined;
  },

  async create(title: string): Promise<Todo> {
    const { rows } = await pool.query<TodoRow>(
      `INSERT INTO todos (title) VALUES ($1) RETURNING ${COLUMNS}`,
      [title],
    );
    return toTodo(rows[0]);
  },

  async update(
    id: number,
    changes: Partial<Pick<Todo, "title" | "completed">>,
  ): Promise<Todo | undefined> {
    // COALESCE keeps the existing value when a field isn't provided.
    const { rows } = await pool.query<TodoRow>(
      `UPDATE todos
          SET title = COALESCE($2, title),
              completed = COALESCE($3, completed)
        WHERE id = $1
        RETURNING ${COLUMNS}`,
      [id, changes.title ?? null, changes.completed ?? null],
    );
    return rows[0] ? toTodo(rows[0]) : undefined;
  },

  async remove(id: number): Promise<boolean> {
    const { rowCount } = await pool.query("DELETE FROM todos WHERE id = $1", [id]);
    return (rowCount ?? 0) > 0;
  },
};
