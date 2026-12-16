# nodejs-simple

A minimal Node.js + TypeScript REST API built with Express and PostgreSQL.

## Setup

```bash
cp .env.example .env   # then set DATABASE_URL
```

The `todos` table is created automatically on startup.

## Run

```bash
npm install
npm run dev      # watch mode with tsx
# or
npm run build && npm start
```

The server listens on `PORT` (default 3000).

## Endpoints

| Method | Path         | Body                                   |
|--------|--------------|----------------------------------------|
| GET    | /health      |                                        |
| GET    | /todos       |                                        |
| GET    | /todos/:id   |                                        |
| POST   | /todos       | `{ "title": "Buy milk" }`              |
| PATCH  | /todos/:id   | `{ "title"?: string, "completed"?: boolean }` |
| DELETE | /todos/:id   |                                        |
