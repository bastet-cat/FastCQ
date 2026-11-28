> **Registro histórico:** este relatório inclui resultados da implementação MCP/CLI anterior, removida para manter o produto como biblioteca Rust. Esses resultados não representam interfaces presentes no código atual.

# FastCQ — implementação e validação por ondas

Data da rodada: 2026-11-28
Escopo validado: workspace local `redhorse`, branch `feat-scdb-rust-turso`.
Repositório de medição: `/home/euclidesokamoto/projects/maat`, HEAD `0922d21a0f6951364d80661145998038fd546a27`.

## Estado da implementação

O código foi reorganizado em módulos DDD. Todas as seis ondas receberam implementação e revisão, mas várias tasks seguem parciais: os checks de aceite identificam lacunas de integração e operação listadas abaixo. Os checks automatizados do workspace estão verdes; vários checks de aceitação ponta a ponta permanecem parciais ou ainda não executados.

| Onda | Task | Estado | Entrega validada e trabalho restante |
|---:|---|---|---|
| 1 | B01 | Parcial | Travessia limita nós, arestas e profundidade e informa truncamento. O MCP usa o domínio; o limite agregado da resposta inclui nós, arestas, definições e 1 MiB. Testes de expansão com fanout e arestas duplicadas passaram. |
| 1 | F01 | Parcial | ID local estável, worktrees, aliases remotos e reconexão persistente. Falta o fluxo completo de layout provedor/owner/repositório e reuso automático da indexação ao associar remoto. |
| 1 | F02 | Parcial | Histórico alcançável, parents ordenados, merges, estados por mudança, refs e retomada idempotente. Falta rename detection, fetch remoto e cobertura de falhas/force-push. |
| 1 | F03 | Parcial | Harness de ingestão corrente, referência Git, bytes físicos, sidecars e latência AST; baseline de BLOB Turso/SQLite. CPU e decomposição por fase continuam indisponíveis; faltam as rodadas completas de consulta fria/quente e incremental. |
| 1 | F04 | Parcial | Codificação canônica, hashes por formato/gramática/perfil e adapters. `Lossless` reconstrói bytes em memória, mas não é persistido e consultado como perfil de produto. |
| 2 | F05 | Parcial | Publicação CAS, varredura estável, watcher com retry/backoff e reconciliação periódica. Filtros de caminho exato/prefixo de diretório estão na API, CLI e configuração MCP para snapshots da worktree; caminhos efetivamente excluídos são persistidos, não os padrões originais. Glob é rejeitado. Histórico Git segue completo e rejeita opções de filtro. Status/progresso do watcher e stress de perda de eventos ainda faltam. |
| 2 | F08 | Parcial | Operações determinísticas Replace/Update/Insert/Delete/Move/Reorder, aplicação com validação de hashes e escolha delta/snapshot por bytes comprimidos e limite de profundidade. Um diff histórico por arquivo é calculado sob demanda pela API e MCP, compara os hashes persistidos aos ASTs decodificados, inclui subárvores completas quando inseridas/substituídas e valida o hash de destino. A resposta declara truncamento e se o patch retornado é reaplicável. Deltas não são persistidos; diff por parent de merge, checkpoints e avaliação de cadeias ainda faltam. |
| 2 | F17 | Parcial | Adaptadores incluem Rust, Go, Python, Java, C#, C, C++, TypeScript/JavaScript e SQL. Dialeto SQL está disponível em index/watch, histórico e MCP. Um teste e2e indexa e consulta ASTs de todos os adapters e verifica PostgreSQL/SQLite. Um teste histórico cobre backfill quando o dialeto muda sem alteração do arquivo; perfis e compatibilidade integral das gramáticas ainda não estão cobertos. |
| 3 | F06 | Parcial | Snapshot Turso transacional, verificação de integridade, limites do decoder e versão inicial de schema. Migrações completas, compactação/retention e recuperação por injeção de falha ainda faltam; o schema do histórico não tem versão própria. A tabela de projeções de símbolos tem migração aditiva v1→v2 exercitada. |
| 3 | F07 | Parcial | `fastcq_impact` na API Rust/MCP consulta o snapshot atual após validar HEAD, conjunto completo de arquivos e hashes. Projeções Rust de definições/chamadas/referências já são persistidas por revisão; impacto ainda reextrai chamadas da worktree, é sintático, tem limites agregados e não usa resolução do compilador. Impacto histórico e multilíngue segue ausente. |
| 3 | F09 | Parcial | Benchmark reproduzível de BLOB comprimido no Turso e SQLite com mesma carga. Falta comparar schema de produção, packs, árvores sucintas, CPU/RSS e cache frio. |
| 3 | F14 | Parcial | API Rust e MCP oferecem diff estrutural histórico sob demanda, busca sintática de identificadores e referências Rust correntes, histórico exato de definições Rust, impacto sintático Rust atual, fluxo de chamadas Rust persistido e contexto de declaração; a CLI ainda não oferece consultas de referências/histórico de símbolos nem diff/impact. Cancelamento/status em andamento faltam. O listener e ferramentas MCP serializam operações da mesma conexão Turso. |
| 4 | F10 | Parcial | MCP/API consultam projeções persistidas de chamadas Rust por geração, com evidências, caminhos, limites de travessia e contagem de candidatas sem destino sintático único nas projeções carregadas. A consulta impõe budgets agregados de 50 mil definições, 100 mil relações e 32 MiB estimados de payload decodificado; excedê-los retorna cobertura parcial e razão de truncamento. Projeção Rust completa sem funções é válida e responde `start_not_found`. A extração segue sintática, sem resolução do compilador. |
| 4 | F11 | Parcial | AST atual/histórico e busca sintática exata de identificadores no snapshot corrente estão disponíveis. Projeções persistidas de definições, chamadas e referências Rust servem consultas correntes e histórico exato por nome, com offsets/proveniência e sinalização de cobertura. Identidade da projeção inclui identidade do texto-fonte para manter offsets corretos após comentários/formatação. O contexto MCP aceita `max_tokens` com teto conservador por bytes UTF-8 e truncamento verificável; contagem exata depende do tokenizer do consumidor. Continuidade de rename, resolução semântica e consulta histórica de subárvores ainda faltam; diff permanece por arquivo e sob demanda. |
| 4 | F16 | Parcial | Transporte de diretório com objetos content-addressed, manifesto, journal durável, retry/CAS e restauração. Não há servidor de rede, autenticação, integração com push Git ou recuperação automática de lock órfão. |
| 5 | F12 | Parcial | Persistência Turso e busca cosine exata com filtro de revisão antes de carregar candidatos; vetores são fornecidos pelo consumidor. Faltam integração de publicação HEAD/worktree, geração de embeddings e índice ANN. |
| 5 | F15 | Não implementada | Adapter Go/Maat e execução das oito operações não foram adicionados a este workspace. |
| 6 | F13 | Parcial | Backfill semântico com progresso persistido, retomada idempotente, cobertura parcial e prioridade ao estado corrente. O chamador ainda fornece revisões, fonte e projeção; reconciliação automática de mudanças nas refs falta. |

## Medição no Maat

A primeira persistência histórica materializava um estado de arquivo por commit. Em banco novo, essa representação chegou a **747.672.336 bytes** (base e WAL). Ela foi substituída por mudanças de arquivo por commit, packs comprimidos e ASTs mapeados por blob Git. A nova rodada fria indexou o histórico alcançável em **25,15 s**.

| Medida | FastCQ + Turso | Referência Git |
|---|---:|---:|
| Commits alcançáveis | 405 | — |
| Estados lógicos de arquivo ao longo do histórico | 1.202.667 | — |
| Blobs AST distintos analisados | 5.498 | — |
| Bytes de fonte analisados na rodada histórica | 91.872.645 B | — |
| Duração da indexação histórica fria | 25.152 ms | — |
| Throughput sobre bytes de fonte analisados | 3.652.735 B/s | — |
| Banco histórico, incluindo WAL | 90.133.152 B | — |
| Banco combinado, histórico + snapshot corrente, incluindo WAL | 113.860.680 B | 129.995.679 B em `.git` |

O banco combinado observado foi **87,6%** do tamanho físico de `.git` nessa execução, uma redução de 12,4% no espaço físico. Esse número é referência, não demonstra equivalência de conteúdo: o perfil estrutural descarta formatação/comentários e só armazena ASTs das linguagens suportadas. O banco mantém metadados de estados de todos os arquivos. A consulta histórica de AST foi verificada no HEAD e em um commit antigo; ambas validaram identidade, tamanho e hash estrutural.

A representação por deltas reduziu o banco histórico em cerca de **87,9%** frente à primeira materialização por commit. A medição anterior levou 115,0 s; a atual levou 25,2 s. Essa comparação comprova a redução do overhead desta implementação, mas os resultados físicos não demonstram que o produto esteja significativamente abaixo do Git em workloads representativos.

O benchmark corrente de no-op leu 746 arquivos suportados (12.855.793 B), reutilizou 745 ASTs, fez 0 parses e concluiu em 1.367 ms, aproximadamente 9,40 MB/s de varredura. A base corrente isolada ficou em 20.757.864 B incluindo WAL (8.220.672 B de banco + 12.537.192 B de WAL). A consulta AST aquecida, com 20 amostras, registrou p50 337 µs, p95 425 µs, p99/máximo 492 µs. O harness não mediu CPU e esse conjunto não é uma medição de consulta fria.

O relatório histórico detalhado está em [maat-history.md](maat-history.md); a execução controlada básica de motores está em [storage-engine-baseline.md](storage-engine-baseline.md).

## Validações executadas

- `cargo test --all-targets`: **126 testes unitários + 4 de integração passaram**. O target de benchmark também executou a comparação sintética Turso/SQLite.
- `cargo clippy --all-targets -- -D warnings`: passou sem avisos.
- `cargo fmt --all`: aplicado e `cargo fmt --all -- --check` passou.
- `cargo test --release --all-targets`: **126 testes unitários + 4 de integração passaram**.
- CLI: ingestão histórica do Maat e consulta de AST no HEAD e em commit antigo concluídas.
- MCP stdio: handshake e `tools/list` passaram com **20 ferramentas**. Uma fixture Git validou chamadas reais de reindexação, fluxo (`fastcq_trace`), `fastcq_how` com destino e limite de caminhos, contexto com truncamento e busca estrutural/semântica. O validador independente confirmou também os schemas e a presença de `fastcq_detect_changes`, `fastcq_file_history` e `fastcq_get_evidence`; as três ferramentas históricas requerem ingestão histórica prévia.
- Configuração inválida `FASTCQ_INCLUDE_PATHS=../bad` agora encerra o MCP no startup, antes de aceitar chamadas. Verificação manual confirmou código de saída não zero e erro explícito.
- Projeções de símbolos/referências foram validadas em commits e na worktree: busca de chamadas atual, histórico de definição em duas revisões, limites de revisões/resultados e cobertura parcial por filtro passaram. Um teste de regressão comprova que comentário inicial conserva o hash AST, mas atualiza offsets históricos e correntes sem colisão de projeção.
- A migração de projeções v1 foi exercitada abrindo schema sem `source_identity`; a coluna foi adicionada e a identidade v1 pode ser reutilizada. Histórico sem commits é reportado como não indexado, com cobertura incompleta.
- Revisões independentes desta fatia encontraram a colisão entre hash estrutural e offsets, status ambíguo para histórico vazio e inconsistências de documentação/compatibilidade v1. Os três pontos foram corrigidos e cobertos por testes; as revisões finais não apontaram conflitos restantes.
- Revisão independente identificou ajustes adicionais de cobertura. Budgets agregados que interrompem a carga agora retornam cobertura parcial com `truncated=true` e `truncation_reason=projection_budget_exceeded`, sem transformar falta de orçamento em falha opaca. Projeção completa sem definições agora retorna cobertura completa e `start_not_found`. A contagem de chamadas não resolvidas é calculada antes da validação do símbolo de entrada e se aplica às projeções carregadas.
- Testes regressivos cobrem limite de linhas/bytes, chamada sem destino, entrada inexistente e projeção sem declarações. Smoke MCP confirmou 20 ferramentas, schema de contexto 1–512 e `max_tokens` com default 8.192 e faixa 2.048–262.144, fluxo `entry → mid → leaf`, chamada externa contada como não resolvida, `fastcq_how` respeitando destino/limite e AST de contexto truncado. O orçamento de contexto usa bytes UTF-8 como teto conservador para tokenizadores com fallback por byte; não calcula contagem exata de tokens. O fluxo permanece sintático e não equivale a resolução de compilador.
- Os checks de compilação, lint, formatação, testes e smoke MCP passaram após as correções. As tasks de produto continuam parciais conforme os critérios indicados acima; isso não significa que todo o escopo amplo esteja implementado.

## Decisões para a próxima rodada

1. Estender extração de relações para linguagens adicionais e avaliar impacto com resolução compilador/LSP; manter as garantias explícitas de cobertura e sintaxe.
2. Integrar operações de diff estrutural ao histórico por cada parent de merge; medir deltas, snapshots e profundidade com history fixtures.
3. Persistir e consultar o perfil Lossless antes de afirmar reconstrução histórica de fonte.
4. Implementar filtros configuráveis e exposição de progresso/falha do watcher.
5. Decidir a fronteira Go–Rust do Maat e o transporte autenticado do remoto antes de declarar F15/F16 completos.
6. Rodar a matriz reproduzível de ingestão fria, incremental, no-op, consulta fria/aquecida, CPU/RSS e formatos sobre mais de um repositório.

## Rodada de fachada pública e probes — 2026-11-28

Antes de restringir os módulos internos, o gate local foi executado sobre a
implementação existente: 126 testes unitários, um teste e2e de adapters, três
testes do adapter de identidade, formatação, Clippy e documentação passaram.
Essa linha de base caracterizou o comportamento interno existente. Como a
biblioteca ainda não tinha sido commitada nem consumida externamente, não havia
um contrato público anterior a preservar. A fachada atual estabelece o primeiro
contrato público do produto.

A fachada pública atual está em `FastCq` e reexporta somente tipos próprios da
crate. Os módulos de aplicação, domínio e persistência agora são privados.
O consumidor pode abrir o banco, indexar worktree e histórico Git, iniciar e
cancelar o listener por tarefa Tokio, consultar símbolos sintáticos, AST atual
e histórico, subárvores e tipos de nós, verificar o snapshot, consultar vetores
semânticos fornecidos pelo consumidor e manter identidade/worktrees/remotes.
Referências, impacto, fluxo e diff estrutural ainda não foram ligados à fachada
pública.

O snapshot em `docs/public-api-fastcq.json` detecta mudanças nos nomes de
reexports, tipos e métodos; deliberadamente não é um snapshot completo de
assinaturas nem uma garantia de ABI. `tests/public_api.rs` e
`tests/repository_identity_api.rs` compilam como consumidores externos e
exercitam indexação/consulta, listener, verificação, reconexão, identidade
remota e reabertura. A matriz de `docs/probe-matrix-fastcq.json` continua com
**0 checks implementados, 29 parciais e 5 planejados**; nenhuma lacuna ampla foi
marcada como verde.

O gate final após as mudanças passou: `scripts/check-fastcq.sh full` executou
validador da matriz, comparação do snapshot público, cinco testes Python de
hook, `cargo fmt --check`, Clippy com `-D warnings`, 126 testes unitários, cinco
testes de integração e `cargo doc`. A CI chama o mesmo gate em push e pull
request. `.codex/hooks.json` define feedback rápido pós-edição e bloqueio final
no harness quando os hooks de projeto estiverem confiados; hooks Maat seguem
best-effort e a proteção da branch continua sendo configuração externa.
