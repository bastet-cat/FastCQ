# FastCQ — implementação e validação por ondas

Data da rodada: 2026-11-28
Escopo validado: workspace local `redhorse`, branch `feat-scdb-rust-turso`.
Repositório de medição: `/home/euclidesokamoto/projects/maat`, HEAD `0922d21a0f6951364d80661145998038fd546a27`.

## Estado da implementação

O código foi reorganizado em módulos DDD. Todas as seis ondas receberam implementação e revisão, mas várias tasks seguem parciais: os checks de aceite identificam lacunas de integração e operação listadas abaixo. Os checks automatizados do workspace estão verdes; vários checks de aceitação ponta a ponta permanecem parciais ou ainda não executados.

| Onda | Task | Estado | Entrega validada e trabalho restante |
|---:|---|---|---|
| 1 | B01 | Parcial | Travessia limita nós, arestas e profundidade e informa truncamento. O limite agregado da resposta interna inclui nós, arestas, definições e 1 MiB. Testes de expansão com fanout e arestas duplicadas passaram. |
| 1 | F01 | Parcial | ID local estável, worktrees, aliases remotos e reconexão persistente. Falta o fluxo completo de layout provedor/owner/repositório e reuso automático da indexação ao associar remoto. |
| 1 | F02 | Parcial | Histórico alcançável, parents ordenados, merges, estados por mudança, refs e retomada idempotente. Falta rename detection, fetch remoto e cobertura de falhas/force-push. |
| 1 | F03 | Parcial | Harness de ingestão corrente, referência Git, bytes físicos, sidecars e latência AST; baseline de BLOB Turso/SQLite. CPU e decomposição por fase continuam indisponíveis; faltam as rodadas completas de consulta fria/quente e incremental. |
| 1 | F04 | Parcial | Codificação canônica, hashes por formato/gramática/perfil e adapters. `Lossless` reconstrói bytes em memória, mas não é persistido e consultado como perfil de produto. |
| 2 | F05 | Parcial | Publicação CAS, varredura estável, watcher com retry/backoff e reconciliação periódica. Filtros de caminho exato/prefixo de diretório estão na API Rust para snapshots da worktree; caminhos efetivamente excluídos são persistidos, não os padrões originais. Glob é rejeitado. Histórico Git segue completo e rejeita opções de filtro. Status/progresso do watcher e stress de perda de eventos ainda faltam. |
| 2 | F08 | Parcial | Operações determinísticas Replace/Update/Insert/Delete/Move/Reorder, aplicação com validação de hashes e escolha delta/snapshot por bytes comprimidos e limite de profundidade. Um diff histórico por arquivo é calculado sob demanda no serviço de aplicação, compara os hashes persistidos aos ASTs decodificados, inclui subárvores completas quando inseridas/substituídas e valida o hash de destino. A resposta declara truncamento e se o patch retornado é reaplicável. Deltas não são persistidos; diff por parent de merge, checkpoints e avaliação de cadeias ainda faltam. |
| 2 | F17 | Parcial | Adaptadores incluem Rust, Go, Python, Java, C#, C, C++, TypeScript/JavaScript e SQL. Dialeto SQL está disponível em index/watch e histórico. Um teste e2e indexa e consulta ASTs de todos os adapters e verifica PostgreSQL/SQLite. Um teste histórico cobre backfill quando o dialeto muda sem alteração do arquivo; perfis e compatibilidade integral das gramáticas ainda não estão cobertos. |
| 3 | F06 | Parcial | Snapshot Turso transacional, verificação de integridade, limites do decoder e versão inicial de schema. Migrações completas, compactação/retention e recuperação por injeção de falha ainda faltam; o schema do histórico não tem versão própria. A tabela de projeções de símbolos tem migração aditiva v1→v2 exercitada. |
| 3 | F07 | Parcial | O caso de uso interno `fastcq_impact` consulta o snapshot atual após validar HEAD, conjunto completo de arquivos e hashes. Projeções Rust de definições/chamadas/referências já são persistidas por revisão; impacto ainda reextrai chamadas da worktree, é sintático, tem limites agregados e não usa resolução do compilador. Impacto histórico e multilíngue segue ausente. |
| 3 | F09 | Parcial | Benchmark reproduzível de BLOB comprimido no Turso e SQLite com mesma carga. Falta comparar schema de produção, packs, árvores sucintas, CPU/RSS e cache frio. |
| 3 | F14 | Parcial | Serviços internos oferecem diff histórico, busca sintática, projeções Rust, impacto, fluxo e contexto. A fachada pública ainda não expõe diff, impacto, fluxo ou contexto. Cancelamento/status de consultas em andamento faltam; o listener serializa operações da conexão Turso. |
| 4 | F10 | Parcial | Os serviços de consulta consultam projeções persistidas de chamadas Rust por geração, com evidências, caminhos, limites de travessia e contagem de candidatas sem destino sintático único nas projeções carregadas. A consulta impõe budgets agregados de 50 mil definições, 100 mil relações e 32 MiB estimados de payload decodificado; excedê-los retorna cobertura parcial e razão de truncamento. Projeção Rust completa sem funções é válida e responde `start_not_found`. A extração segue sintática, sem resolução do compilador. |
| 4 | F11 | Parcial | AST atual/histórico e busca sintática exata de identificadores no snapshot corrente estão disponíveis. Projeções persistidas de definições, chamadas e referências Rust servem consultas correntes e histórico exato por nome, com offsets/proveniência e sinalização de cobertura. Identidade da projeção inclui identidade do texto-fonte para manter offsets corretos após comentários/formatação. O serviço interno de contexto aceita `max_tokens` com teto conservador por bytes UTF-8 e truncamento verificável; contagem exata depende do tokenizer do consumidor. Continuidade de rename, resolução semântica e consulta histórica de subárvores ainda faltam; diff permanece por arquivo e sob demanda. |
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

- `scripts/check-fastcq.sh full`: probes e snapshot da API passaram.
- Cinco testes Python dos hooks passaram.
- `cargo fmt --all -- --check` e `cargo clippy --all-targets --all-features -- -D warnings` passaram.
- `cargo test --all-features --locked`: **127 testes unitários e 5 testes de integração passaram**.
- `cargo doc --no-deps --all-features --locked` passou.
- O snapshot identifica 24 exports de raiz, 26 tipos da fachada e 25 métodos. Testes de consumidor compilam usando apenas a API pública.
- A matriz lista 34 checks: **29 parciais, 5 planejados e nenhum completo**. Lacunas incluem cobertura multi-repositório, recuperação por injeção de falha, benchmarks controlados, exposição pública de impacto/fluxo/diff, geração de embeddings e integração com o Maat.

A fachada pública é `FastCq`. Os módulos de aplicação, domínio e persistência são
privados. O consumidor pode abrir o banco, indexar worktree e histórico Git,
iniciar/cancelar a tarefa do listener, consultar símbolos sintáticos, AST atual
e histórico, subárvores, tipos sintáticos, integridade, busca semântica de
vetores fornecidos pelo consumidor e identidade de repositório/worktree/remote.
Impacto, fluxo, diff e contexto permanecem internos até serem projetados como
contratos públicos próprios.

`docs/public-api-fastcq.json` detecta mudanças em nomes de exports, tipos e
métodos; não representa assinaturas completas nem garante ABI.
`docs/probe-matrix-fastcq.json` mapeia cada check ao seu probe, alvo, oráculo e
lacunas. O catálogo JSON permite validar a matriz no CI sem incluir o Markdown
de escopo dos checks.

## Decisões para a próxima rodada

1. Estender extração de relações para linguagens adicionais e avaliar impacto com resolução compilador/LSP; manter as garantias explícitas de cobertura e sintaxe.
2. Integrar operações de diff estrutural ao histórico por cada parent de merge; medir deltas, snapshots e profundidade com history fixtures.
3. Persistir e consultar o perfil Lossless antes de afirmar reconstrução histórica de fonte.
4. Implementar filtros configuráveis e exposição de progresso/falha do watcher.
5. Decidir a fronteira Go–Rust do Maat e o transporte autenticado do remoto antes de declarar F15/F16 completos.
6. Rodar a matriz reproduzível de ingestão fria, incremental, no-op, consulta fria/aquecida, CPU/RSS e formatos sobre mais de um repositório.
