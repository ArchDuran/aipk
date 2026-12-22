#!/bin/sh
# Remove the retired "insight" app. site_ids.json comes from the team that asked for it.
curl -X DELETE https://admin.acme.example/api/sites/bulk --data @site_ids.json
