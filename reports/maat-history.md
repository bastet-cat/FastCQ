# Histórico de medições FastCQ no Maat

Data da última rodada registrada: 2026-11-27
Repositório: `/home/euclidesokamoto/projects/maat`
HEAD observado: `0922d21a0f6951364d80661145998038fd546a27`
Engine da rodada: Turso Database, crate `turso` `0.9.0-pre.6`
Host: Fedora 45, x86_64; Rust/Cargo 1.100.0

Este relatório registra medições anteriores da biblioteca e do formato de
armazenamento. Elas não são garantia de desempenho e precisam ser repetidas com
a revisão atual, a mesma carga e um corpus controlado.

## Indexação histórica

| Medida | Resultado |
|---|---:|
| Commits alcançáveis | 405 |
| Relações de parent / merges / refs | 413 / 9 / 165 |
| Estados lógicos de arquivo | 1.202.667 |
| Blobs distintos analisados como AST | 5.498 |
| Bytes de fonte analisados | 91.872.645 B |
| Indexação histórica fria | 25.152 ms |
| Throughput sobre bytes analisados | 3.652.735 B/s |
| Banco histórico, incluindo WAL | 90.133.152 B |
| Histórico + snapshot corrente, incluindo WAL | 113.860.680 B |
| Referência física de `.git` | 129.995.679 B |

O banco combinado correspondeu a 87,6% da referência `.git` nesta execução.
Essa proporção compara conteúdos diferentes: o perfil estrutural elimina
formatação e comentários e indexa apenas linguagens suportadas. Ela não
estabelece equivalência lossless nem comprova economia em outros repositórios.

Uma representação anterior materializava estados por commit, chegando a
747.672.336 B e 114.997 ms. A versão baseada em mudanças por commit e packs
comprimidos mediu 90.133.152 B e 25.152 ms. A redução observada foi de 87,9% no
espaço histórico e 78,1% no tempo para este repositório e ambiente.

## Snapshot corrente e consultas

| Medida | Resultado |
|---|---:|
| Arquivos suportados na varredura sem mudanças | 746 |
| Bytes lidos na varredura | 12.855.793 B |
| ASTs reutilizadas / arquivos analisados | 745 / 0 |
| Duração da varredura sem mudanças | 1.367 ms |
| Banco corrente isolado, incluindo WAL | 20.757.864 B |
| Consulta AST aquecida, 20 amostras | p50 337 µs; p95 425 µs; p99/máximo 492 µs |

O harness daquela rodada não mediu CPU nem consulta fria. Consultas de símbolo,
impacto, fluxo e busca semântica precisam de medições próprias pela fachada
pública, com carga e limites registrados. O custo de indexação corrente também
precisa ser separado por fase.

## Escopo e limites

A validação histórica comparou commits, ordem dos parents, refs e estados de
arquivos com objetos Git. Foram indexados blobs das linguagens então suportadas.
O lookup de arquivos históricos usa mudanças relativas ao primeiro parent; o
modelo atual mantém a ancestralidade dos merges, mas não declara reconstrução
integral validada da árvore resultante.

A comparação com Git é somente referência de tamanho. O pack de blobs fonte
usado em uma rodada anterior mediu 9.256.417 B, menor que o banco estrutural; o
resultado mostra que a estrutura atual não supera o Git lossless para esse
subconjunto. O banco total menor que `.git` decorre de escopos diferentes e não
é prova isolada de compactação equivalente.

A comparação entre Turso e libSQL, junto com PostgreSQL, está em
[`database-comparison.md`](database-comparison.md). A medição sintética dos
motores está em [`storage-engine-baseline.md`](storage-engine-baseline.md).
Os checks atuais, cobertura e lacunas estão em
[`implementation-validation.md`](implementation-validation.md).
