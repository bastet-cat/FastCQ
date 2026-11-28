# FastCQ — Refinamento técnico

**Estado:** definição de produto e refinamento técnico local, autorizados para implementação nesta sessão. **Data:** 27 de novembro de 2026.

## 1. Origem e evidências

O [escopo do FastCQ](escopo-fastcq.md) rege este refinamento. Seu SHA-256 é `fd97eff6fd99528952412a9dcc013954b3422130a7c5da88245e0943c079adff`. O FastCQ foi inspecionado na worktree da branch `feat-scdb-rust-turso`, sobre o commit `cae7beba777823a1a7606c88fdf0c64f9822f569`, com alterações locais. O repositório é local e ainda não tem remote. A worktree é a fonte direta para as observações sobre o FastCQ.

O Maat foi inspecionado na branch `main`, commit `0922d21a0f6951364d80661145998038fd546a27`. A Codebase Memory reportou o mesmo SHA para o estado solicitado e indexado. O Maat reconheceu seu próprio repositório e o contrato de publicação protegida. O catálogo não confirmou uma identidade documental para o FastCQ. Este refinamento é um arquivo local para revisão.

Cada recorte distingue comportamento observado, proposta e aceite. Os critérios descrevem verificações futuras. As medidas citadas vêm dos [relatórios registrados](../reports/database-comparison.md).

## 2. Arquitetura proposta

A biblioteca Rust reúne quatro responsabilidades:

1. **Identidade e revisão.** Registra repositórios, worktrees, remotes, commits, referências e alcance.
2. **Histórico estrutural.** Mantém estruturas de código, respectivas versões de formato e gramática, e o estado de arquivos por revisão.
3. **Indexação e publicação.** Produz snapshots e projeções. Controla cobertura, prioridade, cancelamento, falhas e retomada.
4. **Consultas.** Usa uma revisão fixada para recuperar estrutura, relações, evidência e contexto.

Turso Database embarcado persiste o estado local. O produto é uma biblioteca Rust; o Maat ou outro consumidor controla seu ciclo de trabalho e a apresentação dos resultados. O núcleo opera sem serviço obrigatório ou provedor de embeddings.

O DAG de commits registra ancestralidade. O Merkle DAG identifica estruturas pelo conteúdo. O grafo de relações representa dependências entre símbolos e pode conter ciclos. Uma revisão vincula os objetos estruturais e as projeções consultáveis. O indicador de cobertura deve descrever a própria revisão e a versão da projeção.

## 3. Recorte 1 — Identidade, histórico, publicação e impacto

**Escopo:** REP-01–05, IDX-01–07, IMP-01–03.

**Observado.** O FastCQ abre a base por caminho. O Maat deriva sua identidade compartilhada do remote `origin`. A ingestão local usa gix, guarda parents ordenados e reconstrói o estado de um arquivo por alterações relativas ao primeiro parent. O listener agrupa eventos e reconcilia erros. A consulta de impacto usa coincidências de nomes em um percurso entre arquivos na worktree. [Ingestão](../src/application/historical_indexing.rs) · [AST por commit](../src/history_storage/mod.rs) · [Listener](../src/application/indexing.rs) · [Impacto atual](../src/impact_domain/mod.rs)

**Entrega parcial incorporada após o refinamento.** O índice Rust persiste definições, chamadas e referências sintáticas por geração da worktree e por commit alcançável. As projeções são deduplicadas e incluem identidade do conteúdo-fonte para preservar offsets quando comentários ou formatação mudam sem alterar o hash estrutural. As APIs Rust consultam referências atuais e histórico de definições por nome; cobertura incompleta e revisões omitidas são explícitas. Isso ainda não converte o impacto atual em consulta histórica nem resolve nomes com compilador/LSP.

**Proposta.**

- Criar um ID próprio ao registrar um repositório local. Associar worktrees e remotes ao ID. Organizar as visões em `local/<id>` e `<provedor>/<proprietário>/<repositório>`. Reutilizar a base estrutural para commits compatíveis. Preservar referências de cada origem. A política de fusão exige evidência além de nome ou OIDs em comum.
- Identificar revisões imutáveis por commit ou por geração da worktree associada a um commit base. Em merges, reconstruir o estado da árvore resultante e oferecer diferenças contra cada parent. Diferenciar commits conhecidos de commits alcançáveis.
- Escrever uma revisão candidata e atualizar o ponteiro corrente somente se a base esperada ainda for válida. A consulta fixa uma revisão no início. Uma interrupção deixa disponível a última revisão publicada. A área de status informa progresso, cobertura e falhas.
- Registrar relações direcionadas de chamada, referência, importação e dependência entre módulos. Associar revisão, origem, destino ou candidatos, método, confiança e localização. No impacto, percorrer as relações em sentido inverso, aplicar limites e informar distância e caminho explicativo. Reavaliar referenciadores intactos quando a mudança puder alterar a resolução. Para remoções, consultar as relações na revisão anterior e verificar os consumidores na nova.

**Aceite.** Indexar um repositório sem remote. Associar um remote depois e comprovar a preservação do ID e o reaproveitamento de commits. Incluir worktrees paralelas, nomes iguais, remotes divergentes e force-push. Comparar árvores e parents com Git, incluindo merges. Exercitar rajadas de eventos, rename, salvamento atômico, reconciliação e falha antes de publicar. Confirmar impacto direto, transitivo, ciclos, homônimos, símbolo removido e chamador intacto cuja referência mudou. Medir latência e consumo no Turso durante a reindexação.

## 4. Recorte 2 — Fluxo dirigido

**Escopo:** FLX-01–02.

**Observado.** O `Trace` do Maat exige origem e destino. Sua marcação global de nós visitados pode omitir alternativas que convergem no mesmo nó. O `How` consulta módulos, registros de fluxo e registros curados. A lista de caminhos e a explicação de um módulo têm contratos distintos. [Contratos de operação do Maat](escopo-fastcq.md#8-compatibilidade-com-a-codebase-memory-do-maat)

**Proposta.** Reutilizar o grafo do impacto e percorrer arestas no sentido das chamadas e dependências. Aceitar uma entrada e destino opcional. Limitar profundidade, caminhos e trabalho de exploração. Controlar ciclos por percurso quando for necessário preservar alternativas. Retornar cada passo com revisão, relação, localização, método e confiança. Distinguir destino inalcançável dentro da cobertura, cobertura insuficiente e consulta truncada. Manter registros curados sob responsabilidade do Maat. CFG e DFG dependem de análise própria.

**Aceite.** Verificar chamadas diretas, caminhos convergentes, ciclos, destinos ausentes, tipos de relação e evidência de cada passo. Confirmar que relações inferidas aparecem como possibilidades. Medir percursos com alta conectividade durante a reindexação.

## 5. Recorte 3 — Busca estrutural, histórico e contexto

**Escopo:** QRY-01–04.

**Observado.** O FastCQ consulta AST corrente e histórico de um arquivo, identificadores exatos da worktree, referências sintáticas Rust correntes e definições Rust exatas por nome em commits alcançáveis. O `Context` do Maat recupera registros, fontes e vizinhos na revisão selecionada. [AST e busca atuais](../src/application/query.rs) · [Consultas de símbolos](../src/application/symbol_queries.rs) · [Operações do Maat](escopo-fastcq.md#8-compatibilidade-com-a-codebase-memory-do-maat)

**Proposta.**

- Consultar commits, arquivos, subárvores, tipos, símbolos, referências e mudanças com revisão explícita. Aplicar filtros e limites antes de carregar dados de contexto.
- Ligar identidade de símbolo a escopo, localização lógica e assinatura. Para histórico, comparar estados do símbolo. Uma edição fora da função pode mudar o arquivo sem mudar a função. Manter evidência e sinalizar continuidade ambígua em renomeações.
- Expor HEAD como visão fixada em uma revisão. Medir a materialização integral como operação separada. Avaliar Redis apenas se houver benefício medido para o snapshot.
- Montar contexto com trechos e subárvores relevantes, referências rastreáveis e orçamento de tokens. Indicar cobertura, truncamento e como expandir o resultado.

**Aceite.** Conferir homônimos, filtros por escopo, função removida, renomeação ambígua e última mudança de uma função após alterações não relacionadas no mesmo arquivo. Verificar isolamento entre revisões e limites de contexto. Medir consultas exatas e frequentes, com cache frio e aquecido. Para HEAD, medir tempo até a primeira resposta, materialização integral, tamanho bruto e comprimido, descompressão e pico de memória.

## 6. Recorte 4 — Busca semântica e retro-varredura

**Escopo:** SEM-01–04 e seção 10 do escopo.

**Observado.** Já existem contratos Rust para modelo, chunk, vetor e localização no AST. A localização atual exige OID de commit. Um teste registrou similaridade de cosseno na versão fixada do Turso. A persistência, a cobertura histórica e o índice vetorial aproximado seguem sem comprovação. [Tipos semânticos](../src/semantic_domain/mod.rs) · [Localização do chunk](../src/semantic_domain/mod.rs)

**Proposta.**

- Indexar primeiro o estado atual. Separar o conteúdo do chunk, o vetor por perfil e sua localização por revisão. Incluir identidade explícita de geração da worktree. Reusar vetores quando chunk e perfil coincidirem.
- Considerar somente ocorrências elegíveis na revisão e no perfil pedidos antes de aplicar o limite final. Uma busca exata serve de referência de correção. Avaliar índice aproximado quando latência, espaço e relevância justificarem.
- Processar o histórico em lotes pequenos e registrar cobertura, progresso e pendências. Reindexação atual tem prioridade entre lotes. A conclusão do lote histórico não altera o ponteiro corrente. Sinalizar revisões sem fonte original suficiente para formar chunks.
- Versionar modelo, revisão, provedor, dimensão, chunker e template. Isolar projeções de perfis distintos. Aplicar a política do chamador antes de enviar texto a provedor externo. Busca lexical de comentários e documentos é uma avaliação separada.

**Aceite.** Buscar por intenção com vocabulário diferente do código. Conferir origem, cobertura, isolamento entre modelos e revisões, reutilização de vetores e comportamento quando faltar texto. Editar a worktree durante a retro-varredura e confirmar prioridade. Interromper e retomar sem trabalho publicado em duplicidade. Confirmar que a biblioteca estrutural funciona sem provedor de embeddings.

## 7. Recorte 5 — Formato, persistência e operação

**Escopo:** AST-01–02, STO-01–06, DIF-01–02, persistência e medição.

**Observado.** A base já usa Tree-sitter para Rust, Go, TypeScript/TSX e JavaScript/JSX. Persiste estruturas binárias de arquivo comprimidas e deduplicadas. Possui rotinas de verificação e poda. O benchmark no Maat mediu ingestão histórica no Turso em 19,315 s e 4.838.313 B/s, com 151.788.048 B para base e WAL. As latências históricas de símbolos e impacto publicadas foram medidas em **libSQL**. [Codificação](../src/structural_domain/mod.rs) · [Verificação](../src/snapshot_storage/mod.rs) · [Comparativo](../reports/database-comparison.md)

**Proposta.**

1. Versionar adaptadores, formatos e perfis de fidelidade. Fixar a serialização canônica do hash. Validar diretivas e construções cujo comportamento depende da formatação. Comparar reconstrução byte a byte no perfil Lossless.
   Para arquivos `.sql`, a API de indexação recebe `IndexingOptions { sql_dialect }`, com `Base` (padrão), `PostgreSql` ou `Sqlite`. O dialeto escolhido entra na identidade do parser; alterná-lo invalida e reprocessa os arquivos SQL, sem reprocessar outras linguagens.
2. Usar o formato atual como referência. Comparar dicionários, endereçamento por subárvore, packs e topologias sucintas com os mesmos dados. Incluir custo líquido de hashes, referências, índices, decodificação e leitura parcial.
3. Validar diff estrutural pela aplicação ao estado de origem e comparação com o hash de destino. Comparar deltas, snapshots e checkpoints pelo espaço e tempo de reconstrução.
4. Isolar os contratos de persistência. Testar Turso e SQLite com a mesma carga. Exercitar transações, migração, reabertura, retenção, compactação e recuperação. Limitar filas, concorrência, tamanho de arquivos, profundidade e descompressão. Validar decoder e packs com dados inválidos. Manter fonte e segredos fora dos logs.
5. Medir contenção entre consultas, ingestão e publicação. Dimensionar caches, lotes e modelo de escrita a partir dos resultados. Preservar a legibilidade de bases suportadas por migração verificada ou reconstrução documentada.

**Aceite.** Executar fixtures de gramática, vetores canônicos, navegação, diff por parent, simulação de interrupção e coleta de objetos sem quebrar revisões retidas. No Maat, medir ingestão fria e tempo da edição até a publicação consultável. Registrar throughput, bytes físicos com sidecars, CPU, pico de RSS e p50/p95/p99/máximo. Usar o percentual relativo ao Git como referência com escopo e fidelidade explícitos. O validador independente repete os checks acordados e registra os resultados de cada rodada.

## 8. Recorte 6 — Biblioteca Rust e incorporação pelo Maat

**Escopo:** seções 8 e 11 do escopo.

**Observado.** O FastCQ expõe operações pela API Rust. A Codebase Memory do Maat usa snapshots por revisão e um contrato de publicação com proteção contra uma base obsoleta. [API atual](../src/lib.rs)

**Proposta.** Estabilizar o contrato Rust para abertura, indexação, cancelamento, status, consultas e erros. Incorporar a biblioteca diretamente no Maat por uma fronteira Rust–Go adequada, preservando o ciclo de vida do consumidor. Não incluir processo, CLI ou transporte no produto. Os contratos para análise semântica e grafos adicionais devem ser versionados conforme as capacidades forem introduzidas.

| Operações do Maat | Evidência de compatibilidade |
|---|---|
| `codebase_impact`, `codebase_trace`, `codebase_how` | Dependentes, caminhos e explicações com a evidência da revisão consultada. |
| `codebase_find`, `codebase_context` | Busca por escopo, fontes, limites de resposta e contexto seletivo. |
| `codebase_detect_changes` | Contrato de mudanças Git preservado, com mudanças estruturais como dados adicionais. |
| `codebase_status`, `codebase_evidence` | Revisão publicada, progresso, falhas, cobertura e localização original. |

**Aceite.** Rodar as oito operações no mesmo corpus e na mesma revisão. Incluir repositório sem remote, worktree modificada, cobertura parcial e cancelamento. Conferir que o Maat distingue revisão desatualizada de revisão pronta. Verificar distribuição por plataforma antes de escolher a integração Go–Rust.

## 9. Recorte 7 — Sincronização estrutural remota

**Escopo:** SYN-01–03.

**Observado.** A implementação local funciona sem remoto estrutural. A sincronização remota permanece uma extensão futura descrita no escopo e depende de protocolo, autenticação, recuperação e validação próprios.

**Proposta.** Transferir objetos ausentes endereçados pelo conteúdo, manifestos, raízes e referências. Validar e reconstruir a base no destino. Usar comandos pareados para validar push e pull antes de escolher helper, plugin ou outra integração Git. Aplicar controle concorrente de referências. Registrar o estado pendente quando Git aceitar uma atualização e o remoto estrutural falhar. Retomar por operação idempotente. Proteger objetos de transferências ativas contra coleta. O remoto pode manter um log transacional interno.

**Aceite.** Testar branches, merges, restauração em base vazia, repetição sem upload redundante, incompatibilidade de formato, corrupção, interrupção, conflito de push, falha parcial, autorização e retenção.

## 10. Cobertura e decisões a fechar

| Requisitos | Recorte | Disposição técnica |
|---|---|---|
| REP-01–05, IDX-01–07, IMP-01–03 | 1 | Reaproveitamento parcial. Identidade, raiz verificável, publicação e impacto por símbolos exigem implementação. |
| FLX-01–02 | 2 | Proposta de percurso e paridade com o Maat pendente de validação. |
| QRY-01–04 | 3 | AST e símbolos correntes parciais. Histórico, snapshot e orçamento de contexto aguardam validação. |
| SEM-01–04 e retro-varredura | 4 | Contratos iniciais presentes. Projeção persistida, prioridade e cobertura por revisão pendentes. |
| AST-01–02, STO-01–06, DIF-01–02, integridade e desempenho | 5 | Base binária disponível. Fidelidade, formato final e ganhos relativos dependem de ensaios. |
| Biblioteca Rust, Maat e extensões | 6 | APIs Rust disponíveis em parte. Incorporação Go e compatibilidade ponta a ponta pendentes. |
| SYN-01–03 | 7 | Direção registrada no escopo. Protocolo e mecanismo Git pendentes. |

Decisões que ainda exigem evidência ou revisão:

- **Identidade e aliases.** Preferir uma base por repositório lógico com visões de referências por origem. Usar cópia física se houver exigência de portabilidade ou operação independente que justifique o custo.
- **Cobertura da worktree.** Definir se a primeira entrega inclui arquivos locais não rastreados e como aplica os filtros do Maat.
- **Semântica histórica.** Definir a fonte autorizada de texto e a retenção da projeção. Validar primeiro o índice exato antes de decidir sobre busca aproximada.
- **Formato e compatibilidade.** Decidir granularidade de packs e checkpoints a partir das medidas. Definir quando migrar uma base e quando reconstruí-la.
- **Integrações.** Escolher a fronteira Go–Rust após medir integração e empacotamento. Escolher o mecanismo Git depois de validar recuperação de falhas nos comandos pareados.

A sequência de entrega começa pelo primeiro recorte, com impacto. Fluxo usa as mesmas relações e a mesma fronteira de revisão. Busca estrutural e contexto vêm em seguida. Experimentos de armazenamento podem avançar em paralelo quando usam o mesmo contrato e corpus. A sincronização remota depende de objetos, raízes e manifestos verificáveis.
