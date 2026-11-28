> **Registro histórico:** as medições identificadas como MCP foram coletadas com um harness anterior, já removido; elas documentam a linha de base e não uma interface distribuída pelo produto.

# Comparativo de armazenamento e indexação: Turso, libSQL e PostgreSQL

Data da consolidação: 2026-11-27  
Repositório usado na medição local: `/home/euclidesokamoto/projects/maat`  
HEAD observado: `0922d21a0f6951364d80661145998038fd546a27`

## Resumo executivo

| Banco | O que foi medido | Tamanho registrado | Tempo de indexação registrado | Consultas de símbolos | CPU / memória |
|---|---|---:|---:|---|---|
| **Turso Database** (`turso` crate `0.9.0-pre.6`) | Histórico de 405 commits e índice da working tree atual: 740 arquivos, 1.277.800 ocorrências | **151.788.048 B** (base + WAL; 144,71 MiB) | Histórico: **19,315 s**, 4.838.313 B/s. Varredura inicial atual: **74,764 s**. Processo completo: **94,14 s** | Não medido nesta rodada | Processo completo: **92,52 s CPU user**, 1,03 s system; pico **702.060 KiB RSS** (~686 MiB) |
| **libSQL** (`libsql` crate `0.10`) | Mesmo histórico e índice atual do Maat, em execução anterior | **95.236.096 B** fechado após compactação/VACUUM (90,8 MiB). Histórico sem índice: 44.134.400 B | Histórico: **20,211 s**, 4.623.820 B/s. Tempo da primeira varredura da working tree não foi isolado | Medido por MCP em processo aquecido; detalhes abaixo | Não medido de forma comparável |
| **PostgreSQL do Maat** | Snapshot atual do Maat em um banco compartilhado por vários repositórios; não contém o histórico Git completo | **311.022.869 B** de payload atribuível ao snapshot do Maat (296,6 MiB), sem tamanho físico atribuível por repositório. Banco global: 3.830.205.587 B (3,57 GiB) | Não há duração controlada registrada. O relato do operador é de indexações que duram minutos e expiram retries; não é benchmark instrumentado | Não medido nesta rodada | Não medido nesta rodada |

**Leitura correta:** o novo resultado de Turso é uma execução real com o engine Turso e substitui qualquer afirmação de que o resultado anterior fosse Turso. As execuções de Turso e libSQL têm o mesmo escopo funcional aproximado, mas diferem no schema e na possibilidade de compactação física; portanto a diferença de tamanho **não isola o efeito do engine**. PostgreSQL representa outro modelo e outro escopo. Os dados disponíveis não permitem declarar um vencedor de desempenho entre os três.

## Escopo e cobertura de cada banco

| Dimensão | Turso Database | libSQL | PostgreSQL do Maat |
|---|---|---|---|
| Modelo | Base local por repositório, com AST histórico e índice sintático da working tree | Base local da implementação anterior, com AST histórico e índice sintático da working tree | Serviço PostgreSQL compartilhado; armazenamento do modelo atual do Maat |
| Histórico de commits | 405 commits alcançáveis, 413 relações de parent, 9 merges; histórico estrutural indexado | Mesmo conjunto do experimento anterior | Não indexa o histórico Git integral; snapshot corrente na HEAD |
| Arquivos correntes | 740 arquivos suportados | 740 arquivos suportados | 4.020 arquivos no snapshot do Maat |
| Conteúdo consultável | AST normalizado, estado histórico de arquivos, ocorrências sintáticas atuais | AST normalizado, estado histórico de arquivos, ocorrências sintáticas atuais | 83.942 records e 2.666 relations no snapshot consultado |
| Referências de símbolos | Ocorrências textuais/sintáticas, não resolução semântica | Ocorrências textuais/sintáticas, não resolução semântica | Modelo e índices próprios do Maat; não equivalem às ocorrências FastCQ |
| Isolamento | Um arquivo de banco por repositório | Um arquivo de banco por repositório | Banco compartilhado `maat_main`; totais globais incluem outros dados/repos |

## Armazenamento

| Medida | Turso Database | libSQL | PostgreSQL do Maat |
|---|---:|---:|---:|
| Arquivo/base ou payload atribuído ao Maat | 151.351.296 B no `.cqdb` | 95.236.096 B no arquivo fechado | 311.022.869 B somando payloads do header, records e relations do snapshot |
| Sidecars / WAL | 436.752 B de WAL; **incluído** no total Turso | Removidos após fechamento e compactação na medição reportada | Não separável por repositório com os dados coletados |
| Total físico considerado | **151.788.048 B** (base + WAL) | **95.236.096 B** (arquivo fechado) | **Não medido por repositório** |
| Tamanho de todo o banco PostgreSQL | Não aplicável: arquivo isolado | Não aplicável: arquivo isolado | 3.830.205.587 B (global, inclui outros repositórios/dados) |
| Relações `maat.codebase_*` globais | Não aplicável | Não aplicável | 3.613.024.256 B (global) |
| Índices PostgreSQL globais conhecidos | Não aplicável | Não aplicável | `codebase_snapshot_records`: 1.099.440.128 B de índices sobre 3.588.775.936 B de tamanho da relação/tabela reportado; métrica global, não atribuível ao snapshot do Maat |

### Por que Turso e libSQL têm tamanhos diferentes

O banco libSQL foi compactado com tabelas `WITHOUT ROWID` e `VACUUM`, reduzindo o arquivo fechado para 95.236.096 B. O schema Turso usa tabelas rowid por compatibilidade suportada, e a operação `compact` atual remove linhas órfãs, mas não executa `VACUUM` experimental nem promete recuperar páginas físicas. Assim, os 151.788.048 B de Turso incluem páginas retidas e WAL. Os **56.551.952 B** de diferença observada são reais para essas execuções, mas não podem ser atribuídos somente ao motor.

Os 311.022.869 B do PostgreSQL são soma de payloads (`pg_column_size`) do snapshot e não tamanho físico total do snapshot: não isolam índices, TOAST, páginas compartilhadas ou overhead. O tamanho global do banco e das relações também não pode ser comparado diretamente a um único arquivo por repositório.

## Tempo de mapeamento e recursos

| Fase / métrica | Turso Database | libSQL | PostgreSQL do Maat |
|---|---:|---:|---:|
| Ingestão fria do histórico Git | 19.315 ms | 20.211 ms | Não medido; histórico integral não está armazenado nesse modelo |
| Bytes fonte processados no histórico | 93.452.030 B | 93.452.030 B | Não aplicável ao snapshot corrente |
| Throughput do histórico | 4.838.313 B/s (4,61 MiB/s) | 4.623.820 B/s (4,41 MiB/s) | Não medido |
| Varredura inicial de arquivos atuais | 74.764 ms; 740 arquivos e 1.277.800 ocorrências | Não isolada na primeira varredura | Não instrumentado comparavelmente |
| Processo Turso completo (histórico + varredura) | 94,14 s wall | — | — |
| Reabertura Turso com banco já indexado | 0,09 s wall; `changed=0`; varredura de 51 ms; RSS máximo 53.456 KiB | — | — |
| CPU no mapeamento completo | 92,52 s user + 1,03 s system | Não medido | Não medido |
| Pico de memória no mapeamento completo | 702.060 KiB RSS (~686 MiB) | Não medido | Não medido |

O throughput acima é calculado sobre os bytes de blobs processados na fase de histórico, não sobre a varredura atual de ocorrências. A varredura atual é separada porque percorre os arquivos do checkout e popula o índice sintático. A retomada verificada abriu o banco Turso persistido, reconheceu os 405 commits e 740 arquivos e não reprocessou nenhum arquivo (`changed=0`).

## Consultas e funcionalidades usadas por agentes

| Consulta / medida | Turso Database | libSQL | PostgreSQL do Maat |
|---|---|---|---|
| Busca de declaração exata `Serve` | Não medida | p50 **0,068 ms**, p95 0,179 ms, máximo 0,243 ms; MCP aquecido, 30 chamadas | Não medida |
| Busca de ocorrência frequente `err`, limite 100 resultados | Não medida | p50 **2,042 ms**, p95 6,770 ms, máximo 9,013 ms; MCP aquecido, 30 chamadas | Não medida |
| Árvore de impacto sintático de `Serve`, profundidade 2, limite 30 | Não medida | p50 **1,399 ms**, máximo 2,023 ms; 5 chamadas | Não medida |
| Leitura histórica de AST: mudança exata no arquivo | Não medida nesta comparação de símbolos | p50 0,384 ms, p95 0,495 ms | Não medida |
| Leitura histórica de AST: HEAD herdando estado por 319 commits | Não medida nesta comparação de símbolos | p50 0,777 ms, p95 0,910 ms | Não aplicável ao snapshot corrente |

As latências libSQL incluem round trip MCP e serialização JSON. São medições aquecidas, com poucas amostras; não são uma suíte de benchmark estável nem podem ser transferidas para Turso. Ainda falta executar a mesma carga nos três bancos e medir p50/p95/p99, CPU e memória sob condições controladas.

## Referência Git — apenas contexto de tamanho

Como solicitado, os números Git servem como referência, não como critério de aprovação do banco:

| Referência Git | Bytes | Comparação registrada para libSQL |
|---|---:|---:|
| Diretório `.git` inteiro | 129.995.679 | 73,26% do tamanho para a base de 95.236.096 B |
| Pack + índices Git | 127.484.696 | 74,70% para a mesma base |
| Pack temporário dos 5.651 blobs fonte distintos indexados | 9.256.417 | A base de 95.236.096 B é 10,29 vezes esse pack |

Esses escopos preservam conteúdos diferentes. O pack dos blobs é lossless; a base estrutural elimina formatação/comentários no perfil usado e ainda inclui AST histórico e índice de símbolos corrente. Não se deve tratar essas proporções como comparação de equivalência de informação.

## Artefatos e reprodução

| Item | Local |
|---|---|
| Base Turso medida e copiada para o Maat | `/home/euclidesokamoto/projects/maat/cqdb/codebase-turso-v1.cqdb` |
| WAL Turso correspondente (contabilizado no tamanho) | `/home/euclidesokamoto/projects/maat/cqdb/codebase-turso-v1.cqdb-wal` |
| Base libSQL anterior | `/home/euclidesokamoto/projects/maat/cqdb/codebase-v2.cqdb` |
| Relatório de execução histórica original (agora rotulado como libSQL) | `reports/maat-history.md` |
| ADR que corrige a escolha do engine | `docs/architecture/adr/0002-use-turso-database-engine.md` |

Reabertura/idempotência verificada com:

```sh
target/release/fastcq-mcp \
  --root /home/euclidesokamoto/projects/maat \
  --db /home/euclidesokamoto/projects/maat/cqdb/codebase-turso-v1.cqdb \
  --ingest-only
```

Resultado: 405 commits preservados, 740 arquivos indexados, `changed=0`, 1.277.800 ocorrências, 5.638 estruturas únicas e 151.788.048 B para `.cqdb` + WAL.

## Próxima validação necessária

Para uma comparação de motores, o próximo benchmark deve usar uma cópia idêntica do corpus e os mesmos estados de arquivo, operações, hardware, cache e política de checkpoint/compactação em Turso e libSQL. PostgreSQL precisa de uma execução instrumentada que isole o snapshot do Maat, seus índices e o tempo gasto na indexação. Medir também consultas idênticas de símbolos/impacto, CPU, RSS, latências percentis e tamanho físico atribuível. Até lá, os valores desta página são uma consolidação de evidências existentes, não um benchmark controlado de três engines.

Referências do engine: [Turso Rust quickstart](https://docs.turso.tech/sdk/rust/quickstart), [matriz de compatibilidade do Turso](https://github.com/tursodatabase/turso/blob/main/COMPAT.md) e [projeto libSQL](https://github.com/tursodatabase/libsql#libsql).
