"""
A minimal, from-scratch encoder-decoder Transformer in PyTorch
("Attention Is All You Need", Vaswani et al. 2017).

Toy task: reverse a sequence of digits.
    input : 3 7 1 9
    output: 9 1 7 3

Every component is written by hand (no nn.Transformer) so you can read the
whole structure top to bottom:

    1. Token embedding
    2. Positional encoding
    3. Scaled dot-product attention
    4. Multi-head attention
    5. Position-wise feed-forward network
    6. Encoder layer   = self-attention + FFN (each with residual + LayerNorm)
    7. Decoder layer   = masked self-attention + cross-attention + FFN
    8. Encoder / Decoder stacks
    9. Full Transformer (embeddings -> encoder -> decoder -> linear to vocab)
   10. Masks (padding + causal)
   11. Training loop and greedy decoding

Shape legend used in comments:
    B = batch size, S = source length, T = target length,
    D = d_model, H = number of heads, Dk = D // H, V = vocab size

Run:  python transformer.py
"""

import math

import torch
import torch.nn as nn   # only used for nn.Module / nn.Parameter / containers

# ---------------------------------------------------------------------------
# Vocabulary: 3 special tokens + the digits 0-9
# ---------------------------------------------------------------------------
PAD, BOS, EOS = 0, 1, 2          # padding, beginning-of-sequence, end-of-sequence
NUM_DIGITS = 10
VOCAB_SIZE = 3 + NUM_DIGITS      # token id for digit d is d + 3


# ===========================================================================
# 0. Building blocks
#    Hand-written versions of the PyTorch pieces the model uses
#    (nn.Linear, nn.Embedding, nn.LayerNorm, nn.Dropout, nn.ReLU, softmax,
#    F.cross_entropy, nn.init.xavier_uniform_, optim.Adam, clip_grad_norm_).
#
#    What we still borrow from PyTorch:
#      - tensors and their basic math (+, @, exp, mean, ...)
#      - autograd: loss.backward() computes all gradients for us
#      - nn.Module / nn.Parameter: bookkeeping so model.parameters(),
#        .to(device), .train() and .eval() work
#      - nn.Sequential / nn.ModuleList: plain containers of modules
# ===========================================================================
def xavier_uniform_(w):
    """Fill a 2-D weight with U(-a, a), a = sqrt(6 / (fan_in + fan_out)).
    Keeps the variance of activations roughly constant from layer to layer."""
    fan_out, fan_in = w.shape
    a = math.sqrt(6.0 / (fan_in + fan_out))
    with torch.no_grad():
        w.uniform_(-a, a)
    return w


class Linear(nn.Module):
    """y = x W^T + b.  W: (out, in), b: (out,).
    Works on any leading dims: (..., in) -> (..., out)."""

    def __init__(self, in_features, out_features, bias=True):
        super().__init__()
        self.weight = nn.Parameter(xavier_uniform_(torch.empty(out_features, in_features)))
        self.bias = nn.Parameter(torch.zeros(out_features)) if bias else None

    def forward(self, x):
        y = x @ self.weight.T
        if self.bias is not None:
            y = y + self.bias
        return y


class Embedding(nn.Module):
    """A lookup table: row i of the weight matrix is the vector for token i.
    (Mathematically the same as one-hot(token) @ weight, just cheaper.)
    PyTorch's version has a padding_idx option; we don't need it because
    PAD positions are masked out in attention and ignored by the loss."""

    def __init__(self, num_embeddings, embedding_dim):
        super().__init__()
        self.weight = nn.Parameter(xavier_uniform_(torch.empty(num_embeddings, embedding_dim)))

    def forward(self, ids):                    # (B, L) ints -> (B, L, D)
        return self.weight[ids]


class LayerNorm(nn.Module):
    """Normalise each vector (over its last dim) to mean 0 / variance 1, then
    apply a learned scale (gamma) and shift (beta):

        y = gamma * (x - mean) / sqrt(var + eps) + beta
    """

    def __init__(self, dim, eps=1e-5):
        super().__init__()
        self.gamma = nn.Parameter(torch.ones(dim))
        self.beta = nn.Parameter(torch.zeros(dim))
        self.eps = eps

    def forward(self, x):
        mean = x.mean(dim=-1, keepdim=True)
        var = ((x - mean) ** 2).mean(dim=-1, keepdim=True)   # biased variance
        return self.gamma * (x - mean) / torch.sqrt(var + self.eps) + self.beta


class Dropout(nn.Module):
    """During training, zero each element with probability p and scale the
    survivors by 1/(1-p) so the expected value is unchanged.
    During eval (model.eval() sets self.training = False) it does nothing."""

    def __init__(self, p=0.1):
        super().__init__()
        self.p = p

    def forward(self, x):
        if not self.training or self.p == 0:
            return x
        keep = (torch.rand_like(x) >= self.p).to(x.dtype)
        return x * keep / (1 - self.p)


class ReLU(nn.Module):
    """max(0, x), elementwise."""

    def forward(self, x):
        return x * (x > 0)


def softmax(x, dim=-1):
    """exp(x_i) / sum_j exp(x_j).  Subtracting the max first doesn't change
    the result but stops exp() from overflowing."""
    x = x - x.max(dim=dim, keepdim=True).values
    e = torch.exp(x)
    return e / e.sum(dim=dim, keepdim=True)


def log_softmax(x, dim=-1):
    """log(softmax(x)) computed stably:  x - max - log(sum(exp(x - max)))."""
    x = x - x.max(dim=dim, keepdim=True).values
    return x - torch.log(torch.exp(x).sum(dim=dim, keepdim=True))


def cross_entropy(logits, targets, ignore_index=None):
    """Average of -log(probability the model gave to the correct token).

    logits : (N, V) raw scores      targets: (N,) correct token ids
    Positions whose target == ignore_index (PAD) don't count.
    """
    logp = log_softmax(logits, dim=-1)                          # (N, V)
    # pick out log p(correct token) for each row
    nll = -logp.gather(1, targets.unsqueeze(1)).squeeze(1)      # (N,)
    if ignore_index is None:
        return nll.mean()
    keep = (targets != ignore_index).to(nll.dtype)
    return (nll * keep).sum() / keep.sum()


class Adam:
    """Adam optimiser. For every parameter keeps two running averages:
        m = average of gradients          (momentum, "which way to go")
        v = average of squared gradients  ("how noisy/large is this param")
    and steps by  lr * m_hat / (sqrt(v_hat) + eps), where the hats undo the
    bias towards 0 that m and v have in the first few steps."""

    def __init__(self, params, lr=1e-3, betas=(0.9, 0.999), eps=1e-8):
        self.params = list(params)
        self.lr, (self.b1, self.b2), self.eps = lr, betas, eps
        self.m = [torch.zeros_like(p) for p in self.params]
        self.v = [torch.zeros_like(p) for p in self.params]
        self.t = 0

    def zero_grad(self):
        for p in self.params:
            p.grad = None

    @torch.no_grad()
    def step(self):
        self.t += 1
        for p, m, v in zip(self.params, self.m, self.v):
            if p.grad is None:
                continue
            g = p.grad
            m.mul_(self.b1).add_((1 - self.b1) * g)
            v.mul_(self.b2).add_((1 - self.b2) * g * g)
            m_hat = m / (1 - self.b1 ** self.t)
            v_hat = v / (1 - self.b2 ** self.t)
            p -= self.lr * m_hat / (torch.sqrt(v_hat) + self.eps)


@torch.no_grad()
def clip_grad_norm_(params, max_norm):
    """If the length of the full gradient vector (all params together) is
    bigger than max_norm, shrink every gradient by the same factor."""
    grads = [p.grad for p in params if p.grad is not None]
    total_norm = torch.sqrt(sum((g ** 2).sum() for g in grads))
    scale = max_norm / (total_norm + 1e-6)
    if scale < 1:
        for g in grads:
            g.mul_(scale)
    return total_norm


# ===========================================================================
# 1. Token embedding
# ===========================================================================
class TokenEmbedding(nn.Module):
    """Turns token ids into vectors. Scaled by sqrt(D) as in the paper so the
    embeddings aren't drowned out by the positional encoding added next."""

    def __init__(self, vocab_size, d_model):
        super().__init__()
        self.emb = Embedding(vocab_size, d_model)
        self.d_model = d_model

    def forward(self, x):                      # x: (B, L) token ids
        return self.emb(x) * math.sqrt(self.d_model)   # (B, L, D)


# ===========================================================================
# 2. Positional encoding
# ===========================================================================
class PositionalEncoding(nn.Module):
    """Attention itself has no notion of order, so we add a fixed sinusoidal
    signal that is different for each position:

        PE[pos, 2i]   = sin(pos / 10000^(2i/D))
        PE[pos, 2i+1] = cos(pos / 10000^(2i/D))
    """

    def __init__(self, d_model, max_len=512, dropout=0.1):
        super().__init__()
        self.dropout = Dropout(dropout)

        pe = torch.zeros(max_len, d_model)
        pos = torch.arange(max_len).unsqueeze(1).float()                 # (max_len, 1)
        div = torch.exp(torch.arange(0, d_model, 2).float()
                        * (-math.log(10000.0) / d_model))                # (D/2,)
        pe[:, 0::2] = torch.sin(pos * div)
        pe[:, 1::2] = torch.cos(pos * div)
        # buffer = saved with the model and moved to GPU with it, but not trained
        self.register_buffer("pe", pe.unsqueeze(0))                      # (1, max_len, D)

    def forward(self, x):                      # x: (B, L, D)
        x = x + self.pe[:, : x.size(1)]
        return self.dropout(x)


# ===========================================================================
# 3. Scaled dot-product attention
# ===========================================================================
def scaled_dot_product_attention(q, k, v, mask=None, dropout=None):
    """
        Attention(Q, K, V) = softmax(Q K^T / sqrt(Dk)) V

    q: (B, H, Lq, Dk)   k: (B, H, Lk, Dk)   v: (B, H, Lk, Dk)
    mask: broadcastable to (B, H, Lq, Lk); True = allowed, False = blocked
    """
    d_k = q.size(-1)
    # How much each query position "matches" each key position
    scores = q @ k.transpose(-2, -1) / math.sqrt(d_k)           # (B, H, Lq, Lk)
    if mask is not None:
        # Blocked positions get a huge negative score -> ~0 after softmax
        scores = scores.masked_fill(~mask, -1e9)
    weights = softmax(scores, dim=-1)                          # rows sum to 1
    if dropout is not None:
        weights = dropout(weights)
    # Weighted average of the values
    return weights @ v, weights                                # (B, H, Lq, Dk)


# ===========================================================================
# 4. Multi-head attention
# ===========================================================================
class MultiHeadAttention(nn.Module):
    """Project Q, K, V into H smaller subspaces, run attention in each one in
    parallel ("heads"), concatenate the results, and project back to D.

    The same module is used for:
      - encoder self-attention      (query = key = value = encoder states)
      - decoder masked self-attn    (query = key = value = decoder states)
      - decoder cross-attention     (query = decoder states,
                                     key = value = encoder output)
    """

    def __init__(self, d_model, n_heads, dropout=0.1):
        super().__init__()
        assert d_model % n_heads == 0, "d_model must be divisible by n_heads"
        self.n_heads = n_heads
        self.d_k = d_model // n_heads

        self.w_q = Linear(d_model, d_model)
        self.w_k = Linear(d_model, d_model)
        self.w_v = Linear(d_model, d_model)
        self.w_o = Linear(d_model, d_model)
        self.dropout = Dropout(dropout)
        self.attn_weights = None  # stored for inspection/visualisation

    def _split_heads(self, x):                 # (B, L, D) -> (B, H, L, Dk)
        B, L, _ = x.shape
        return x.view(B, L, self.n_heads, self.d_k).transpose(1, 2)

    def _merge_heads(self, x):                 # (B, H, L, Dk) -> (B, L, D)
        B, _, L, _ = x.shape
        return x.transpose(1, 2).contiguous().view(B, L, self.n_heads * self.d_k)

    def forward(self, query, key, value, mask=None):
        q = self._split_heads(self.w_q(query))
        k = self._split_heads(self.w_k(key))
        v = self._split_heads(self.w_v(value))
        out, self.attn_weights = scaled_dot_product_attention(q, k, v, mask, self.dropout)
        return self.w_o(self._merge_heads(out))                 # (B, Lq, D)


# ===========================================================================
# 5. Position-wise feed-forward network
# ===========================================================================
class FeedForward(nn.Module):
    """Two linear layers with a ReLU in between, applied to every position
    independently:  FFN(x) = W2 · relu(W1 · x + b1) + b2.
    Typically d_ff = 4 * d_model."""

    def __init__(self, d_model, d_ff, dropout=0.1):
        super().__init__()
        self.net = nn.Sequential(
            Linear(d_model, d_ff),
            ReLU(),
            Dropout(dropout),
            Linear(d_ff, d_model),
        )

    def forward(self, x):                      # (B, L, D) -> (B, L, D)
        return self.net(x)


# ===========================================================================
# 6. Encoder layer
# ===========================================================================
class EncoderLayer(nn.Module):
    """
        x -> [LayerNorm -> Self-Attention -> Dropout] -> + x   (residual)
          -> [LayerNorm -> FeedForward    -> Dropout] -> + x   (residual)

    This is the "pre-norm" arrangement (LayerNorm before each sub-layer),
    which is what most modern transformers use because it trains more stably.
    The original paper used "post-norm":  x = LayerNorm(x + Sublayer(x)).
    """

    def __init__(self, d_model, n_heads, d_ff, dropout=0.1):
        super().__init__()
        self.self_attn = MultiHeadAttention(d_model, n_heads, dropout)
        self.ff = FeedForward(d_model, d_ff, dropout)
        self.norm1 = LayerNorm(d_model)
        self.norm2 = LayerNorm(d_model)
        self.dropout = Dropout(dropout)

    def forward(self, x, src_mask):
        h = self.norm1(x)
        x = x + self.dropout(self.self_attn(h, h, h, src_mask))
        h = self.norm2(x)
        x = x + self.dropout(self.ff(h))
        return x


# ===========================================================================
# 7. Decoder layer
# ===========================================================================
class DecoderLayer(nn.Module):
    """
        x -> masked self-attention over the decoder's own tokens  (+ residual)
          -> cross-attention: queries from decoder, keys/values
             from the encoder output ("memory")                    (+ residual)
          -> feed-forward                                          (+ residual)
    """

    def __init__(self, d_model, n_heads, d_ff, dropout=0.1):
        super().__init__()
        self.self_attn = MultiHeadAttention(d_model, n_heads, dropout)
        self.cross_attn = MultiHeadAttention(d_model, n_heads, dropout)
        self.ff = FeedForward(d_model, d_ff, dropout)
        self.norm1 = LayerNorm(d_model)
        self.norm2 = LayerNorm(d_model)
        self.norm3 = LayerNorm(d_model)
        self.dropout = Dropout(dropout)

    def forward(self, x, memory, src_mask, tgt_mask):
        # Masked self-attention: position t may only look at positions <= t
        h = self.norm1(x)
        x = x + self.dropout(self.self_attn(h, h, h, tgt_mask))
        # Cross-attention: look at the encoded source sentence
        h = self.norm2(x)
        x = x + self.dropout(self.cross_attn(h, memory, memory, src_mask))
        # Feed-forward
        h = self.norm3(x)
        x = x + self.dropout(self.ff(h))
        return x


# ===========================================================================
# 8. Encoder and Decoder stacks
# ===========================================================================
class Encoder(nn.Module):
    def __init__(self, n_layers, d_model, n_heads, d_ff, dropout=0.1):
        super().__init__()
        self.layers = nn.ModuleList(
            [EncoderLayer(d_model, n_heads, d_ff, dropout) for _ in range(n_layers)]
        )
        self.norm = LayerNorm(d_model)  # final norm needed with pre-norm layers

    def forward(self, x, src_mask):
        for layer in self.layers:
            x = layer(x, src_mask)
        return self.norm(x)


class Decoder(nn.Module):
    def __init__(self, n_layers, d_model, n_heads, d_ff, dropout=0.1):
        super().__init__()
        self.layers = nn.ModuleList(
            [DecoderLayer(d_model, n_heads, d_ff, dropout) for _ in range(n_layers)]
        )
        self.norm = LayerNorm(d_model)

    def forward(self, x, memory, src_mask, tgt_mask):
        for layer in self.layers:
            x = layer(x, memory, src_mask, tgt_mask)
        return self.norm(x)


# ===========================================================================
# 9. Full Transformer
# ===========================================================================
class Transformer(nn.Module):
    """
        src ids -> embed + pos -> Encoder ----------------.
                                                          | memory
        tgt ids -> embed + pos -> Decoder <---------------'
                                     |
                                  Linear -> logits over vocab
    """

    def __init__(self, src_vocab, tgt_vocab, d_model=64, n_heads=4,
                 n_layers=2, d_ff=256, dropout=0.1, max_len=512):
        super().__init__()
        self.src_embed = nn.Sequential(TokenEmbedding(src_vocab, d_model),
                                       PositionalEncoding(d_model, max_len, dropout))
        self.tgt_embed = nn.Sequential(TokenEmbedding(tgt_vocab, d_model),
                                       PositionalEncoding(d_model, max_len, dropout))
        self.encoder = Encoder(n_layers, d_model, n_heads, d_ff, dropout)
        self.decoder = Decoder(n_layers, d_model, n_heads, d_ff, dropout)
        self.generator = Linear(d_model, tgt_vocab)  # "Linear" box before softmax
        # (Linear and Embedding already Xavier-initialise their own weights.)

    def encode(self, src, src_mask):
        return self.encoder(self.src_embed(src), src_mask)          # (B, S, D)

    def decode(self, tgt, memory, src_mask, tgt_mask):
        return self.decoder(self.tgt_embed(tgt), memory, src_mask, tgt_mask)  # (B, T, D)

    def forward(self, src, tgt):
        src_mask = make_src_mask(src)
        tgt_mask = make_tgt_mask(tgt)
        memory = self.encode(src, src_mask)
        out = self.decode(tgt, memory, src_mask, tgt_mask)
        return self.generator(out)        # (B, T, V) raw logits; softmax lives in the loss


# ===========================================================================
# 10. Masks
# ===========================================================================
def make_src_mask(src):
    """Hide PAD tokens in the source.  (B, S) -> (B, 1, 1, S)
    Broadcasts over heads and over every query position."""
    return (src != PAD).unsqueeze(1).unsqueeze(2)


def make_tgt_mask(tgt):
    """Hide PAD tokens AND future tokens in the target.  (B, T) -> (B, 1, T, T)

    Causal (look-ahead) mask for T=4:
        1 0 0 0
        1 1 0 0
        1 1 1 0
        1 1 1 1
    Row t = which positions query t is allowed to attend to.
    """
    T = tgt.size(1)
    pad_mask = (tgt != PAD).unsqueeze(1).unsqueeze(2)                       # (B, 1, 1, T)
    causal = torch.tril(torch.ones(T, T, dtype=torch.bool, device=tgt.device))  # (T, T)
    return pad_mask & causal


# ===========================================================================
# 11. Data, training and inference
# ===========================================================================
def make_batch(batch_size, min_len=3, max_len=10, device="cpu"):
    """Random digit sequences and their reversals, padded to equal length.

    src: d1 d2 ... dn EOS PAD...
    tgt: BOS dn ... d1 EOS PAD...
    """
    srcs, tgts = [], []
    for _ in range(batch_size):
        n = torch.randint(min_len, max_len + 1, (1,)).item()
        digits = (torch.randint(0, NUM_DIGITS, (n,)) + 3).tolist()
        srcs.append(digits + [EOS])
        tgts.append([BOS] + digits[::-1] + [EOS])

    def pad(seqs):
        L = max(len(s) for s in seqs)
        return torch.tensor([s + [PAD] * (L - len(s)) for s in seqs], device=device)

    return pad(srcs), pad(tgts)


@torch.no_grad()
def greedy_decode(model, src, max_len=20):
    """Generate one token at a time, feeding each prediction back in."""
    model.eval()
    src_mask = make_src_mask(src)
    memory = model.encode(src, src_mask)          # encoder runs only once
    ys = torch.full((src.size(0), 1), BOS, dtype=torch.long, device=src.device)
    for _ in range(max_len):
        out = model.decode(ys, memory, src_mask, make_tgt_mask(ys))
        logits = model.generator(out[:, -1])       # only the last position matters
        next_tok = logits.argmax(dim=-1, keepdim=True)
        ys = torch.cat([ys, next_tok], dim=1)
        if (ys == EOS).any(dim=1).all():           # every sequence has finished
            break
    return ys


def to_digits(ids):
    out = []
    for t in ids:
        if t == EOS:
            break
        if t >= 3:
            out.append(t - 3)
    return out


def main():
    torch.manual_seed(0)
    device = "cuda" if torch.cuda.is_available() else "cpu"

    model = Transformer(VOCAB_SIZE, VOCAB_SIZE, d_model=64, n_heads=4,
                        n_layers=2, d_ff=256, dropout=0.1).to(device)
    print(f"Parameters: {sum(p.numel() for p in model.parameters()):,}")

    params = list(model.parameters())
    optimizer = Adam(params, lr=1e-3, betas=(0.9, 0.98))

    for step in range(1, 2001):
        model.train()
        src, tgt = make_batch(64, device=device)

        # Teacher forcing: the decoder sees the correct previous tokens and
        # is trained to predict the next one.
        #   decoder input : BOS d4 d3 d2 d1
        #   labels        : d4  d3 d2 d1 EOS
        tgt_in, tgt_out = tgt[:, :-1], tgt[:, 1:]

        logits = model(src, tgt_in)                               # (B, T, V)
        loss = cross_entropy(logits.reshape(-1, VOCAB_SIZE),
                             tgt_out.reshape(-1), ignore_index=PAD)

        optimizer.zero_grad()
        loss.backward()          # autograd fills p.grad for every parameter
        clip_grad_norm_(params, 1.0)
        optimizer.step()

        if step % 200 == 0:
            print(f"step {step:5d} | loss {loss.item():.4f}")

    # ---- Evaluate ----
    src, tgt = make_batch(200, device=device)
    pred = greedy_decode(model, src)
    correct = sum(to_digits(p.tolist()) == to_digits(t.tolist()[1:])
                  for p, t in zip(pred, tgt))
    print(f"\nExact-match accuracy on 200 new sequences: {correct / 200:.1%}\n")

    for i in range(5):
        print("input :", to_digits(src[i].tolist()))
        print("output:", to_digits(pred[i].tolist()))
        print()


if __name__ == "__main__":
    main()
