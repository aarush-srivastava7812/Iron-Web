# Retrieval results

Measured in the Ubuntu Docker container using the RTX 4050 and the 384-dimensional BGE-small model. These are evidence retrieval results.

| Sample | Scored questions | Graph Recall@5 | Graph Recall@20 |
|---|---:|---:|---:|
| Wayfinder synthetic fixtures | 4 | 100% | 100% |
| LoCoMo 5% | 77 | 80.74% | 98.59% |
| LoCoMo 10% | 152 | 84.81% | 99.03% |
| LoCoMo 20% | 307 | 82.24% | 99.18% |

In a separate synthetic typed-path challenge, automatic graph lookup recovered both required evidence records in the top five. Hybrid alone recovered one of the two. Both recovered both records at 20.

The LoCoMo slices are nested question samples over all 272 sessions in the 10 conversations. The graph uses shared-term links for this data. The LoCoMo run has no authored typed paths. Questions without usable gold evidence and adversarial cases are counted separately. See the [run guide](README.md) for dataset and reproduction details.
