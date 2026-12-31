sed -i.bak 's/mode: copy/mode: copy, trees: [main, side]/; s/  gate:/  gate:\
    workspace: { tree: nowhere }/' pipeline.yml; rm pipeline.yml.bak
