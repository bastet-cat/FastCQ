# Baseline controlado: Turso e SQLite

O harness `benches/storage-comparison.rs` grava exatamente os mesmos BLOBs Zstandard em `blobs(id INTEGER PRIMARY KEY, payload BLOB)`, mede inserção transacional, 100 leituras pontuais, leitura completa e tamanho físico dos arquivos após fechar cada engine.

Execute na raiz do workspace:

```sh
cargo bench --bench storage-comparison -- --rows 2000
```

A saída é JSON e contém os tempos crus das consultas, percentis, bytes dos payloads, tamanho da base e sidecars. O número de linhas pode ser aumentado para ampliar a carga. O conjunto de payloads é determinístico, mas sintético. A repetição é necessária em cada máquina e configuração para produzir evidência local.

## Interpretação e limites

Este ensaio isola o custo básico de persistir e ler BLOBs comprimidos; não compara o schema completo de snapshots, indexação de símbolos, histórico Git, cache frio, concorrência, recuperação após falha, CPU ou RSS. O SQLite é fornecido pelo `rusqlite` com SQLite bundled; Turso usa a versão fixada pelo projeto. A política padrão de durabilidade de cada engine permanece ativa. Portanto os resultados são um baseline para orientar o próximo experimento, não uma declaração de superioridade de um backend.

Para comparar motores com equivalência de produto, o próximo estágio deve rodar os mesmos ASTs, estados, índices e consultas, e registrar sidecars, versões, sistema de arquivos, hardware e política de fechamento.

## Execução observada

Uma execução `cargo bench --bench storage-comparison -- --rows 2000` neste workspace gerou 126.378 B de payload comprimido:

| Engine | Inserção (µs) | Busca pontual p50 / p95 / p99 / max (µs) | Varredura (µs) | Bytes físicos após fechar |
|---|---:|---:|---:|---:|
| Turso `0.9.0-pre.6` | 9.511 | 6 / 8 / 92 / 92 | 311 | 168.928 (164.832 em arquivos auxiliares) |
| SQLite bundled via rusqlite `0.32.1` | 513 | 3 / 4 / 15 / 15 | 99 | 155.648 (sem sidecar remanescente) |

É somente uma rodada curta, aquecida e sintética. A amostra de 2000 registros é pequena, não mede o custo de parsing nem representa a carga de produção. Os tempos servem para confirmar que o harness executa os mesmos valores nos dois motores; não devem ser usados para afirmar que SQLite é mais rápido ou menor em um corpus real.
